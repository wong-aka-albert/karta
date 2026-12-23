/**
 * 数据模型 v2 的纯函数展示 / 过滤 / 关系口径。
 *
 * 唯一事实来源是 core `DataModelView` 投影：列、读写方、FK、SQL JOIN 与业务协同均来自真实边；
 * 本模块只做确定性排序、分组、标签与源码定位，不猜测表结构或关系。
 */

import type {
  DataColumn,
  DataModelEdge,
  DataModelView,
  DataPartyNode,
  DataTableNode,
  PathEdge,
  TableOwnershipStatus,
} from "../api/types";
import type { InspectorNode } from "./ui";
import type { ViewRecipe } from "../state/recipe";
import { budgetStatusOf, warnMessage, type BudgetAssessment } from "./budgetShared";
import { HARD_NODE_BUDGET } from "./expansion";

export const DATA_MODEL_NODE_BUDGET = 400;
export const DATA_MODEL_EDGE_BUDGET = 2_000;

export const DATA_SOURCES: readonly string[] = [
  ".sql DDL / 迁移脚本（CREATE TABLE、FOREIGN KEY、JOIN ON）",
  "Diesel schema.rs（table! / joinable!）",
  "Prisma .prisma（model / @relation(fields, references)）",
  "SQLAlchemy 模型（__tablename__ / ForeignKey）",
  "源码嵌入式 SQL（别名解析的 JOIN ON 与真实读写）",
];

export const DATA_DEFAULTS = {
  dataDisplay: "overview",
  dataFocusTable: null,
  dataSearch: "",
  dataScope: null,
  dataSharedWritesOnly: false,
  dataImplicitOnly: false,
  dataLimit: 80,
  dataHideTests: true,
} as const;

/** 表节点 ID 直接复用规范表 ID（`table:<name>`）。 */
export function dataTableKey(table: Pick<DataTableNode, "id"> | string): string {
  return typeof table === "string" ? table : table.id;
}

/** 读写参与方节点 ID：按「业务域容器 + 函数/文件 ID」唯一，同函数读写共用一张卡。 */
export function dataPartyKey(party: Pick<DataPartyNode, "container_id" | "id">): string {
  return `party:${party.container_id}|${party.id}`;
}

export interface MergedDataParty {
  key: string;
  primary: DataPartyNode;
  sides: DataPartyNode["side"][];
  parties: DataPartyNode[];
}

export function mergeDataParties(parties: readonly DataPartyNode[]): MergedDataParty[] {
  const grouped = new Map<string, DataPartyNode[]>();
  for (const party of parties) {
    const key = dataPartyKey(party);
    const bucket = grouped.get(key);
    if (bucket) bucket.push(party);
    else grouped.set(key, [party]);
  }
  const merged: MergedDataParty[] = [];
  for (const [key, group] of grouped) {
    const primary = group.find((party) => party.side === "writer") ?? group[0];
    if (!primary) continue;
    merged.push({ key, primary, sides: group.map((party) => party.side), parties: group });
  }
  return merged;
}

export function dataContainerKey(containerId: string): string {
  return `domain:${containerId}`;
}

/** 显式关联（实线）：schema 外键与源码 SQL JOIN。 */
export function isExplicitRelation(edge: Pick<DataModelEdge, "relation">): boolean {
  return edge.relation === "foreign_key" || edge.relation === "sql_join";
}

/** 业务协同（推断虚线）：同事务共写 / 同函数共读写。 */
export function isCoopRelation(edge: Pick<DataModelEdge, "relation">): boolean {
  return edge.relation === "co_transaction" || edge.relation === "co_access";
}

export function isReadWriteRelation(edge: Pick<DataModelEdge, "relation">): boolean {
  return edge.relation === "reads_table" || edge.relation === "writes_table";
}

export interface DataEdgeLink {
  id: string;
  edge: DataModelEdge;
  source: string;
  target: string;
}

/** 解析可布局端点（仅两端都在本次投影表/参与方里）。 */
export function dataEdgeLinks(
  view: Pick<DataModelView, "tables" | "parties" | "edges">,
): DataEdgeLink[] {
  const tables = new Set(view.tables.map((table) => dataTableKey(table)));
  const parties = new Set(view.parties.map((party) => dataPartyKey(party)));
  const links: DataEdgeLink[] = [];
  view.edges.forEach((edge, index) => {
    if (edge.relation === "reads_table" || edge.relation === "writes_table") {
      const side = edge.relation === "reads_table" ? "reader" : "writer";
      const party = view.parties.find((item) => item.id === edge.src && item.side === side);
      if (!party) return;
      const source = dataPartyKey(party);
      if (!parties.has(source) || !tables.has(edge.dst)) return;
      links.push({ id: `e${index}`, edge, source, target: edge.dst });
      return;
    }
    if (!tables.has(edge.src) || !tables.has(edge.dst)) return;
    links.push({ id: `e${index}`, edge, source: edge.src, target: edge.dst });
  });
  return links;
}

export interface DataEdgeVisual {
  stroke: string;
  strokeWidth: number;
  strokeDasharray?: string;
  arrow: "filled" | "hollow" | "diamond";
  opacity: number;
}

/** 写橙实线、读蓝线、FK 绿实线、JOIN 蓝实线、业务协同中性虚线；推断只降低透明度。 */
export function dataEdgeVisual(edge: Pick<DataModelEdge, "relation" | "confidence">): DataEdgeVisual {
  const inferred = edge.confidence === "INFERRED";
  switch (edge.relation) {
    case "writes_table":
      return { stroke: "var(--data-write)", strokeWidth: 2.2, arrow: "filled", opacity: inferred ? 0.9 : 1 };
    case "reads_table":
      return { stroke: "var(--data-read)", strokeWidth: 1.5, strokeDasharray: "6 4", arrow: "filled", opacity: inferred ? 0.86 : 1 };
    case "foreign_key":
      return { stroke: "var(--data-fk)", strokeWidth: 1.8, arrow: "hollow", opacity: 1 };
    case "sql_join":
      return { stroke: "var(--data-read)", strokeWidth: 1.8, arrow: "hollow", opacity: 1 };
    case "co_transaction":
      return { stroke: "var(--text-muted)", strokeWidth: 1.4, strokeDasharray: "5 4", arrow: "hollow", opacity: 0.9 };
    case "co_access":
      return { stroke: "var(--text-muted)", strokeWidth: 1.3, strokeDasharray: "3 4", arrow: "hollow", opacity: 0.82 };
  }
}

/** 精简标签：读 / 写 / 读·写 / FK / JOIN / 同事务 / 协同 · N 函数。 */
export function dataEdgeLabel(
  edge: Pick<DataModelEdge, "relation"> & Partial<Pick<DataModelEdge, "evidence" | "confidence">>,
  combinedReadWrite = false,
): string {
  switch (edge.relation) {
    case "reads_table":
      return combinedReadWrite ? "读·写" : "读";
    case "writes_table":
      return "写";
    case "foreign_key":
      return "FK";
    case "sql_join":
      return "JOIN";
    case "co_transaction":
      return "同事务";
    case "co_access": {
      const count = edge.evidence?.length ?? 1;
      return `协同 · ${count} 函数`;
    }
  }
}

export function relationLabel(relation: DataModelEdge["relation"]): string {
  switch (relation) {
    case "foreign_key":
      return "FK";
    case "sql_join":
      return "JOIN";
    case "co_transaction":
      return "同事务";
    case "co_access":
      return "业务协同";
    case "reads_table":
      return "读";
    case "writes_table":
      return "写";
  }
}

export function dataEdgeTitle(edge: DataModelEdge): string {
  const action = relationLabel(edge.relation);
  const columns = edge.source_column || edge.target_column
    ? ` · ${edge.source_column ?? "?"} → ${edge.target_column ?? "?"}`
    : "";
  const evidence = edge.file ? ` · ${edge.file}:${edge.line}` : "";
  return `${action} · ${edge.src} → ${edge.dst}${columns}${evidence}`;
}

export function ownershipStatusLabel(status: TableOwnershipStatus): string {
  switch (status) {
    case "single_owner":
      return "单域持有";
    case "read_only":
      return "只读";
    case "shared_write":
      return "多域共写";
    case "implicit_only":
      return "隐式表";
  }
}

export type DataTableRiskKind = "shared_write" | "implicit" | "definition_only";

export interface DataTableRisk {
  kind: DataTableRiskKind;
  label: string;
  title: string;
}

/** 表卡的读/写摘要（兼容旧调用）。 */
export function dataTableUsage(
  table: Pick<DataTableNode, "read_count" | "write_count" | "writer_groups">,
): string {
  return `读 ${table.read_count} / 写 ${table.write_count} · 写入域 ${table.writer_groups.length}`;
}

export function dataTableRisks(
  table: Pick<DataTableNode, "is_shared_write" | "is_implicit" | "ownership_status" | "read_count" | "writer_groups">,
): DataTableRisk[] {
  const risks: DataTableRisk[] = [];
  if (table.is_shared_write) {
    const groups = table.writer_groups.length;
    risks.push({
      kind: "shared_write",
      label: "多域共写",
      title: groups > 0
        ? `被 ${groups} 个顶层业务分组同时写入：${table.writer_groups.join("、")}`
        : "被 2 个及以上顶层业务分组同时写入",
    });
  }
  if (table.is_implicit) {
    risks.push({
      kind: "implicit",
      label: "隐式表",
      title: "代码中有读写，但仓库内没有 DDL/ORM 表定义",
    });
  }
  if (!table.is_implicit && !table.is_shared_write && table.ownership_status === "read_only" && table.read_count === 0) {
    risks.push({
      kind: "definition_only",
      label: "仅定义",
      title: "扫描到了表定义，但业务代码里还没有任何 reads_table/writes_table 边",
    });
  }
  return risks;
}

/**
 * 卡片/表档案头额外展示的风险微标：所有权状态徽标已经表达过的语义（多域共写 / 隐式表）
 * 不再重复渲染；仅定义微标由列表场景自行决定是否展示。
 */
export function dataTableSecondaryRisks(
  table: Pick<DataTableNode, "is_shared_write" | "is_implicit" | "ownership_status" | "read_count" | "writer_groups">,
): DataTableRisk[] {
  return dataTableRisks(table).filter((risk) => {
    if (risk.kind === "definition_only") return false;
    if (risk.kind === "shared_write" && table.ownership_status === "shared_write") return false;
    if (risk.kind === "implicit" && table.ownership_status === "implicit_only") return false;
    return true;
  });
}

export function dataPartySite(
  view: Pick<DataModelView, "edges">,
  party: Pick<DataPartyNode, "side" | "id" | "file" | "line" | "site_line">,
): { file: string; line: number } {
  const relation = party.side === "reader" ? "reads_table" : "writes_table";
  const edge = view.edges.find((candidate) => candidate.relation === relation && candidate.src === party.id);
  const line = edge && edge.line > 0 ? edge.line : party.site_line > 0 ? party.site_line : party.line;
  return { file: edge?.file ?? party.file, line };
}

export function inspectorFromTable(table: DataTableNode): InspectorNode {
  return {
    id: table.id,
    label: table.label,
    kind: "db_table",
    file: table.file,
    line: table.line,
    end_line: table.line,
    ...(table.columns_summary ? { signature: table.columns_summary } : {}),
  };
}

export function inspectorFromDataParty(view: Pick<DataModelView, "edges">, party: DataPartyNode): InspectorNode {
  const site = dataPartySite(view, party);
  return { id: party.id, label: party.label, kind: party.kind, file: site.file, line: site.line, end_line: site.line };
}

export function pathEdgeFromDataEdge(edge: DataModelEdge): PathEdge {
  const relation = edge.relation === "reads_table" || edge.relation === "writes_table" || edge.relation === "foreign_key"
    ? edge.relation
    : "foreign_key";
  return {
    src: edge.src,
    dst: edge.dst,
    relation,
    confidence: edge.confidence,
    line: edge.line,
    ...(edge.file === undefined ? {} : { file: edge.file }),
  };
}

export type DataEmptyKind = "no_source" | "filtered" | "focus_missing";

export interface DataEmptyState {
  kind: DataEmptyKind;
  title: string;
  detail: string;
  hints: string[];
  sources: readonly string[];
}

type DataEmptyInput = Pick<DataModelView, "hints" | "total_count" | "tables">;
type DataFilterInput = Pick<ViewRecipe, "dataFocusTable" | "dataScope" | "dataSharedWritesOnly">;

export function hasDataFilters(recipe: DataFilterInput): boolean {
  return (recipe.dataFocusTable ?? "").trim().length > 0
    || (recipe.dataScope ?? "").trim().length > 0
    || recipe.dataSharedWritesOnly;
}

export function dataEmptyState(view: DataEmptyInput, recipe: DataFilterInput): DataEmptyState | null {
  if (view.total_count > 0 && view.tables.length > 0) return null;
  const hints = [...view.hints];
  const joined = hints.join("\n");
  const focus = (recipe.dataFocusTable ?? "").trim();
  if (joined.includes("焦点表")) {
    return {
      kind: "focus_missing",
      title: `焦点表 ${focus || "（未归一）"} 不在当前投影里`,
      detail: "这张表可能已被移除或不在当前投影中，请从数据全景重新选择。",
      hints,
      sources: [],
    };
  }
  if (joined.includes("没有扫描到数据库表") || joined.includes("未扫描到数据库")) {
    return {
      kind: "no_source",
      title: "当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作",
      detail: "数据模型展示仓库中识别到的表定义、读写关系、外键、SQL JOIN 与业务协同关系。",
      hints,
      sources: DATA_SOURCES,
    };
  }
  const filteredByHint = joined.includes("全部被 filters 排除") || joined.includes("过滤条件没有命中") || joined.includes("shared_writes_only");
  if (filteredByHint || hasDataFilters(recipe)) {
    const applied: string[] = [];
    if (focus) applied.push(`焦点 ${focus}`);
    if ((recipe.dataScope ?? "").trim()) applied.push(`scope ${(recipe.dataScope ?? "").trim()}`);
    if (recipe.dataSharedWritesOnly) applied.push("仅多域共写");
    return {
      kind: "filtered",
      title: "当前筛选条件下没有匹配的数据表",
      detail: applied.length > 0 ? `已生效的筛选：${applied.join("、")}。调整筛选条件后再试。` : "索引里扫描到了数据库表，但全部被过滤条件排除。",
      hints,
      sources: [],
    };
  }
  return {
    kind: "no_source",
    title: "当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作",
    detail: "数据模型展示仓库中识别到的表定义、读写关系、外键、SQL JOIN 与业务协同关系。",
    hints,
    sources: DATA_SOURCES,
  };
}

export function dataActiveNodeCount(
  view: Pick<DataModelView, "tables" | "parties" | "containers">,
): number {
  return view.tables.length + mergeDataParties(view.parties).length + view.containers.length;
}

export function dataBudgetAssessment(
  view: Pick<DataModelView, "tables" | "parties" | "containers" | "edges">,
): BudgetAssessment {
  const nodes = dataActiveNodeCount(view);
  const nodeStatus = budgetStatusOf(nodes, DATA_MODEL_NODE_BUDGET, HARD_NODE_BUDGET);
  if (nodeStatus === "block") {
    return {
      status: "block",
      message: `活跃节点 ${nodes} 超过硬护栏 ${HARD_NODE_BUDGET}；请用筛选收窄范围，这里不渲染这张图。`,
    };
  }
  const details: string[] = [];
  if (nodeStatus === "warn") details.push(`活跃节点 ${nodes}（建议上限 ${DATA_MODEL_NODE_BUDGET}）`);
  if (view.edges.length > DATA_MODEL_EDGE_BUDGET) details.push(`表关系边 ${view.edges.length}（建议上限 ${DATA_MODEL_EDGE_BUDGET}）`);
  if (details.length === 0) return { status: "allow", message: null };
  return { status: "warn", message: warnMessage(details, "可仍以当前规模渲染，或用筛选收窄范围。") };
}

/* -------------------------------------------------------------------------- */
/* v2: 左栏过滤 / 表目录                                                       */
/* -------------------------------------------------------------------------- */

export interface DataModelSliceFilters {
  search: string;
  implicitOnly: boolean;
  sharedWritesOnly: boolean;
}

export function dataSliceFilters(
  recipe: Pick<ViewRecipe, "dataSearch" | "dataImplicitOnly" | "dataSharedWritesOnly">,
): DataModelSliceFilters {
  const implicitOnly = recipe.dataImplicitOnly === true;
  return {
    search: recipe.dataSearch ?? "",
    implicitOnly,
    sharedWritesOnly: !implicitOnly && recipe.dataSharedWritesOnly === true,
  };
}

export function isSameDataTable(table: DataTableNode, idOrName: string | null | undefined): boolean {
  if (!idOrName) return false;
  const token = idOrName.trim();
  if (!token) return false;
  return table.id === token || table.label === token || table.id === `table:${token}`;
}

export function findDataTable(tables: readonly DataTableNode[], idOrName: string | null | undefined): DataTableNode | null {
  if (!idOrName) return null;
  return tables.find((table) => isSameDataTable(table, idOrName)) ?? null;
}

type SearchInput = Pick<DataModelView, "tables" | "parties" | "edges">;

function searchHaystack(input: SearchInput, table: DataTableNode): string {
  const parts = [
    table.label,
    table.id,
    table.columns_summary ?? "",
    ...tableColumns(table).map((column) => `${column.name} ${column.ty}`),
    ...table.writer_groups,
    ...table.reader_groups,
  ];
  for (const edge of input.edges) {
    if (edge.relation === "reads_table" || edge.relation === "writes_table") {
      if (edge.dst !== table.id) continue;
      const side = edge.relation === "reads_table" ? "reader" : "writer";
      for (const party of input.parties) {
        if (party.id === edge.src && party.side === side) parts.push(party.label, party.id);
      }
    } else if (isExplicitRelation(edge)) {
      if (edge.src === table.id || edge.dst === table.id) {
        parts.push(edge.source_column ?? "", edge.target_column ?? "");
      }
    }
  }
  return parts.join(" ").toLowerCase();
}

/** 左栏目录与 L1 共用的筛选口径：高风险置顶（共写优先、隐式其后），其余按名称。 */
export function visibleDataTables(view: SearchInput, filters: DataModelSliceFilters): DataTableNode[] {
  const tokens = filters.search.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return view.tables
    .filter((table) => {
      if (filters.implicitOnly && !table.is_implicit) return false;
      if (filters.sharedWritesOnly && !table.is_shared_write) return false;
      if (tokens.length === 0) return true;
      const haystack = searchHaystack(view, table);
      return tokens.every((token) => haystack.includes(token));
    })
    .sort((left, right) => {
      const rank = (table: DataTableNode): number => table.is_shared_write ? 0 : table.is_implicit ? 1 : 2;
      return rank(left) - rank(right)
        || (right.is_shared_write ? right.writer_groups.length : 0) - (left.is_shared_write ? left.writer_groups.length : 0)
        || left.label.localeCompare(right.label);
    });
}

/** 过滤后的投影切片（L1 网格/关系图与计数用）；保留两端都未过滤的显式/协同边。 */
export function sliceDataModelView(view: DataModelView, filters: DataModelSliceFilters): DataModelView {
  const identity = filters.search.trim() === "" && !filters.implicitOnly && !filters.sharedWritesOnly;
  if (identity) return view;
  const tables = visibleDataTables(view, filters);
  const kept = new Set(tables.map((table) => table.id));
  const edges = view.edges.filter((edge) => {
    if (edge.relation === "reads_table" || edge.relation === "writes_table") return kept.has(edge.dst);
    return kept.has(edge.src) && kept.has(edge.dst);
  });
  const sideIds = new Set(edges.filter(isReadWriteRelation).map((edge) => `${edge.relation === "reads_table" ? "reader" : "writer"}|${edge.src}`));
  const parties = view.parties.filter((party) => sideIds.has(`${party.side}|${party.id}`));
  const shared = tables.filter((table) => table.is_shared_write).length;
  const implicit = tables.filter((table) => table.is_implicit).length;
  const single = tables.filter((table) => table.ownership_status === "single_owner").length;
  const readOnly = tables.filter((table) => table.ownership_status === "read_only").length;
  const count = (relation: DataModelEdge["relation"]) => edges.filter((edge) => edge.relation === relation && kept.has(edge.src) && kept.has(edge.dst)).length;
  return {
    ...view,
    summary: {
      total_tables: tables.length,
      shared_write_count: shared,
      implicit_count: implicit,
      single_owner_count: single,
      read_only_count: readOnly,
      foreign_key_count: count("foreign_key"),
      sql_join_count: count("sql_join"),
      co_transaction_count: count("co_transaction"),
      co_access_count: count("co_access"),
    },
    tables,
    parties,
    edges,
    total_count: tables.length,
  };
}

/* -------------------------------------------------------------------------- */
/* 列与关系                                                                    */
/* -------------------------------------------------------------------------- */

/** 结构化列：优先 core 的 `columns`，旧图回退解析 `columns_summary`；隐式表恒为空。 */
export function tableColumns(table: Pick<DataTableNode, "columns" | "columns_summary" | "is_implicit">): DataColumn[] {
  if (table.is_implicit) return [];
  if (table.columns && table.columns.length > 0) return table.columns;
  const text = table.columns_summary?.trim();
  if (!text) return [];
  const columns: DataColumn[] = [];
  let depth = 0;
  let start = 0;
  const push = (raw: string) => {
    const item = raw.trim().replace(/\s*\(\+\d+\s*列\)\s*$/, "").trim();
    if (!item || /^\+\d+\s*列/.test(item)) return;
    const colon = item.indexOf(": ");
    const name = colon >= 0 ? item.slice(0, colon).trim() : item.split(/\s+/)[0] ?? item;
    const rest = colon >= 0 ? item.slice(colon + 2).trim() : item.slice(name.length).trim();
    const flags = rest.match(/(?:\s+(?:PK|FK))+\s*$/)?.[0] ?? "";
    const ty = flags ? rest.slice(0, rest.length - flags.length).trim() : rest;
    columns.push({
      name,
      ty,
      primary_key: /\bPK\b/.test(flags),
      foreign_key: /\bFK\b/.test(flags),
    });
  };
  for (let index = 0; index < text.length; index += 1) {
    const ch = text[index];
    if (ch === "(" || ch === "[") depth += 1;
    else if (ch === ")" || ch === "]") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      push(text.slice(start, index));
      start = index + 1;
    }
  }
  push(text.slice(start));
  return columns;
}

/** 兼容旧调用名：返回结构化列。 */
export const parseTableColumns = tableColumns;

export function columnCount(table: Pick<DataTableNode, "column_count" | "columns" | "columns_summary" | "is_implicit">): number {
  if (table.is_implicit) return 0;
  return Math.max(table.column_count ?? 0, table.columns?.length ?? 0) || (table.columns_summary ? tableColumns(table).length : 0);
}

export interface MergedTableParty {
  key: string;
  party: DataPartyNode;
  sides: Array<"reader" | "writer">;
  reader?: { party: DataPartyNode; site: { file: string; line: number } };
  writer?: { party: DataPartyNode; site: { file: string; line: number } };
  containerId: string;
  group: string;
}

/** L3 左列：同一函数既读又写合并一张卡，并分别保留读/写发生位置。 */
export function mergedTableParties(
  view: Pick<DataModelView, "parties" | "edges">,
  table: Pick<DataTableNode, "id">,
): MergedTableParty[] {
  const byKey = new Map<string, MergedTableParty>();
  for (const party of view.parties) {
    const edge = view.edges.find((candidate) => candidate.src === party.id && candidate.dst === table.id
      && candidate.relation === (party.side === "reader" ? "reads_table" : "writes_table"));
    if (!edge) continue;
    const site = { file: edge.file ?? party.file, line: edge.line > 0 ? edge.line : party.site_line || party.line };
    const key = `${party.container_id}|${party.id}`;
    let entry = byKey.get(key);
    if (!entry) {
      entry = {
        key,
        party,
        sides: [],
        containerId: party.container_id,
        group: party.container_id.replace(/^container:/, ""),
      };
      byKey.set(key, entry);
    }
    if (!entry.sides.includes(party.side)) entry.sides.push(party.side);
    if (party.side === "reader" && !entry.reader) entry.reader = { party, site };
    if (party.side === "writer" && !entry.writer) entry.writer = { party, site };
  }
  return [...byKey.values()].sort((left, right) =>
    left.group.localeCompare(right.group)
    || left.party.file.localeCompare(right.party.file)
    || left.party.line - right.party.line
    || left.party.id.localeCompare(right.party.id));
}

export interface TableRelationEdge {
  direction: "out" | "in";
  edge: DataModelEdge;
  neighborId: string;
  neighborLabel: string;
  neighbor: DataTableNode | null;
}

function relationNeighbor(edge: DataModelEdge, tableId: string): { direction: "out" | "in"; neighborId: string } | null {
  if (edge.src === edge.dst) return null;
  if (edge.src === tableId) return { direction: "out", neighborId: edge.dst };
  if (edge.dst === tableId) return { direction: "in", neighborId: edge.src };
  return null;
}

/** 当前表的 1 跳关联：上区显式 FK/JOIN（引用父表/出边在前，被子表引用/入边其后）；下区业务协同。 */
export function tableRelationEdges(
  view: Pick<DataModelView, "tables" | "edges">,
  table: Pick<DataTableNode, "id">,
): { explicit: TableRelationEdge[]; coop: TableRelationEdge[] } {
  const explicit: TableRelationEdge[] = [];
  const coop: TableRelationEdge[] = [];
  const tableById = new Map(view.tables.map((item) => [item.id, item]));
  for (const edge of view.edges) {
    if (!isExplicitRelation(edge) && !isCoopRelation(edge)) continue;
    const neighbor = relationNeighbor(edge, table.id);
    if (!neighbor) continue;
    const entry: TableRelationEdge = {
      ...neighbor,
      edge,
      neighborLabel: tableById.get(neighbor.neighborId)?.label ?? neighbor.neighborId.replace(/^table:/, ""),
      neighbor: tableById.get(neighbor.neighborId) ?? null,
    };
    (isExplicitRelation(edge) ? explicit : coop).push(entry);
  }
  const relationRank = (relation: DataModelEdge["relation"]) =>
    relation === "foreign_key" ? 0 : relation === "sql_join" ? 1 : relation === "co_transaction" ? 2 : 3;
  explicit.sort((left, right) =>
    (left.direction === right.direction ? 0 : left.direction === "out" ? -1 : 1)
    || relationRank(left.edge.relation) - relationRank(right.edge.relation)
    || left.neighborLabel.localeCompare(right.neighborLabel)
    || (left.edge.source_column ?? "").localeCompare(right.edge.source_column ?? "")
    || left.edge.line - right.edge.line);
  coop.sort((left, right) =>
    relationRank(left.edge.relation) - relationRank(right.edge.relation)
    || (right.edge.evidence?.length ?? 1) - (left.edge.evidence?.length ?? 1)
    || left.neighborLabel.localeCompare(right.neighborLabel));
  return { explicit, coop };
}

export interface DataRelatedTable {
  table: DataTableNode;
  hop: number;
}

export interface DataRelatedSlice {
  focus: DataTableNode | null;
  related: DataRelatedTable[];
  tables: DataTableNode[];
  explicitEdges: DataModelEdge[];
  coopEdges: DataModelEdge[];
}

/**
 * L3 关联切片：围绕焦点沿显式 FK/JOIN 展开 1–2 跳；业务协同只收两端都在切片内的卡片级虚线。
 * 所有边都必须来自原投影，绝不补边。
 */
export function relatedDataSlice(
  view: Pick<DataModelView, "tables" | "edges">,
  focusId: string | null,
  hops: 1 | 2,
): DataRelatedSlice {
  const focus = findDataTable(view.tables, focusId);
  if (!focus) return { focus: null, related: [], tables: [], explicitEdges: [], coopEdges: [] };
  const tableIds = new Set(view.tables.map((table) => table.id));
  const explicit = view.edges.filter((edge) => isExplicitRelation(edge) && tableIds.has(edge.src) && tableIds.has(edge.dst));
  const adjacency = new Map<string, Set<string>>();
  for (const edge of explicit) {
    if (!adjacency.has(edge.src)) adjacency.set(edge.src, new Set());
    if (!adjacency.has(edge.dst)) adjacency.set(edge.dst, new Set());
    adjacency.get(edge.src)!.add(edge.dst);
    adjacency.get(edge.dst)!.add(edge.src);
  }
  const distances = new Map<string, number>([[focus.id, 0]]);
  let frontier = [focus.id];
  for (let hop = 1; hop <= hops; hop += 1) {
    const next: string[] = [];
    for (const id of frontier) {
      for (const neighbor of adjacency.get(id) ?? []) {
        if (distances.has(neighbor)) continue;
        distances.set(neighbor, hop);
        next.push(neighbor);
      }
    }
    frontier = next;
    if (frontier.length === 0) break;
  }
  // 只保留沿 BFS 展开真正用到的显式边（焦点↔1 跳、1 跳↔2 跳）；同一层邻表之间的边不参与本层骨架，
  // 避免把 1 跳邻表推到更右的列，制造“看起来像第 2 跳”的假层次。
  const explicitEdges = explicit.filter((edge) => {
    if (!distances.has(edge.src) || !distances.has(edge.dst)) return false;
    if (edge.src === focus.id || edge.dst === focus.id) return true;
    return distances.get(edge.src) !== distances.get(edge.dst);
  });
  // 业务协同是卡片级补充：只要一端已落在显式 1–2 跳切片内就收下，并把对端表纳入查找表
  // （仅用于给协同卡片取真实表名/跳数，不伪造显式关联或列对列端口）。
  const coopEdges = view.edges.filter((edge) =>
    isCoopRelation(edge) && (distances.has(edge.src) || distances.has(edge.dst)));
  const coopDistances = new Map(distances);
  for (const edge of coopEdges) {
    const known = coopDistances.has(edge.src) ? edge.src : coopDistances.has(edge.dst) ? edge.dst : null;
    if (!known) continue;
    const other = known === edge.src ? edge.dst : edge.src;
    if (!coopDistances.has(other) && tableIds.has(other)) {
      coopDistances.set(other, Math.min(hops, (coopDistances.get(known) ?? 0) + 1));
    }
  }
  const tables = view.tables
    .filter((table) => coopDistances.has(table.id))
    .sort((left, right) => (coopDistances.get(left.id) ?? 9) - (coopDistances.get(right.id) ?? 9) || left.label.localeCompare(right.label));
  const related = tables
    .filter((table) => distances.has(table.id) && table.id !== focus.id)
    .map((table) => ({ table, hop: distances.get(table.id) ?? 1 }));
  return { focus, related, tables, explicitEdges, coopEdges };
}

/** 供画布/档案复用的参与方 Inspector。 */
export function inspectorForParty(view: Pick<DataModelView, "edges">, party: DataPartyNode): InspectorNode {
  return inspectorFromDataParty(view, party);
}
