/**
 * 数据模型一等视图的确定性纯前端切片与档案派生函数。
 *
 * 本文件包含:
 * - [`DataModelSliceFilters`] / [`dataSliceFilters`] —目录搜索 + 隐式表/多域共写风险口径；
 * - [`visibleDataTables`] / [`sliceDataModelView`] —同一口径切出图、表目录与 summary 共用的投影，
 *   只从 core 已返回的表、参与方、容器与边里做子集筛选和计数重算，绝不伪造表、边或外键；
 * - [`resolveFocusTable`] / [`findDataTable`] —画布高亮、画布头胶囊与「表档案」共用的焦点解析；
 * - [`tableWritersAndReaders`] / [`partySiteForTable`] / [`parseTableColumns`] / [`tableForeignKeys`]
 *   —右栏「表档案」的真实事实派生；
 * - 配方写入辅助：搜索、风险互斥、焦点表、解析选项 dirty/重置。
 *
 * 口径说明:
 * - `dataImplicitOnly` 是纯前端筛选（core `DataModelOptions` 没有该参数）；
 *   `dataSharedWritesOnly` 同时会经 `dataModelParams` 传给 core，切片里再过滤一次是幂等防御；
 * - 两枚风险芯片在 UI 互斥：开启一枚时关闭另一枚；若外部 URL 同时写入 true，`implicitOnly` 优先；
 * - 搜索按表名/表 ID、列摘要与真实相连的读/写函数（label/id）做大小写不敏感多词 AND 匹配；
 * - ERD 搜索只选择焦点；画布保留 core 同代结果里与焦点连通的真实 FK 邻域，目录只列搜索命中表。
 */

import type {
  DataModelEdge,
  DataModelView as DataModelProjection,
  DataPartyNode,
  DataTableNode,
  PathEdge,
  ViewFilters,
} from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { DATA_DEFAULTS, inspectorFromDataParty, inspectorFromTable } from "../../shared/dataModelShared";
import type { InspectorNode } from "../../shared/ui";

export interface DataModelSliceFilters {
  search: string;
  implicitOnly: boolean;
  sharedWritesOnly: boolean;
}

/** 从 recipe 提取前端切片口径；同时意外为 true 时隐式表优先。 */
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

function isIdentitySlice(filters: DataModelSliceFilters): boolean {
  return filters.search.trim() === "" && !filters.implicitOnly && !filters.sharedWritesOnly;
}

/** 判断 `table` 是否就是给定的焦点值（支持 `table:<name>` 规范 ID 或裸物理表名）。 */
export function isSameDataTable(table: DataTableNode, idOrName: string | null | undefined): boolean {
  if (!idOrName) return false;
  const token = idOrName.trim();
  if (!token) return false;
  return table.id === token || table.label === token || table.id === `table:${token}`;
}

export function findDataTable(
  tables: readonly DataTableNode[],
  idOrName: string | null | undefined,
): DataTableNode | null {
  if (!idOrName) return null;
  return tables.find((table) => isSameDataTable(table, idOrName)) ?? null;
}

type SearchIndexInput = Pick<DataModelProjection, "tables" | "parties" | "edges">;

/** 预构建每张表的小写搜索语料：表名/ID + 列摘要 + 相连读/写函数名与 ID。 */
function buildSearchHaystack(input: SearchIndexInput): Map<string, string> {
  const haystacks = new Map<string, string>();
  for (const table of input.tables) {
    const base = table.columns_summary
      ? `${table.label} ${table.id} ${table.columns_summary}`
      : `${table.label} ${table.id}`;
    haystacks.set(table.id, base.toLowerCase());
  }
  const bySideAndId = new Map<string, DataPartyNode[]>();
  for (const party of input.parties) {
    const key = `${party.side}|${party.id}`;
    const bucket = bySideAndId.get(key);
    if (bucket) bucket.push(party);
    else bySideAndId.set(key, [party]);
  }
  for (const edge of input.edges) {
    const side = edge.relation === "reads_table"
      ? "reader"
      : edge.relation === "writes_table"
        ? "writer"
        : null;
    if (!side) continue;
    const bucket = haystacks.get(edge.dst);
    if (!bucket && !haystacks.has(edge.dst)) continue;
    const parties = bySideAndId.get(`${side}|${edge.src}`) ?? [];
    if (parties.length === 0) continue;
    const extra = parties.map((party) => `${party.label} ${party.id}`).join(" ");
    haystacks.set(edge.dst, `${bucket ?? ""} ${extra.toLowerCase()}`);
  }
  return haystacks;
}

type VisibleTablesInput = Pick<
  DataModelProjection,
  "mode" | "focus_table" | "tables" | "parties" | "edges"
>;

/**
 * 目录、图切片、计数共用的表过滤函数。
 * ERD 焦点表（`view.focus_table`）始终保留在切片内，其余非焦点表按搜索/风险过滤。
 */
export function visibleDataTables(
  view: VisibleTablesInput,
  filters: DataModelSliceFilters,
): DataTableNode[] {
  const tokens = filters.search.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const erdFocus = view.mode === "erd" ? (view.focus_table ?? null) : null;
  const haystacks = tokens.length > 0 ? buildSearchHaystack(view) : null;
  return view.tables.filter((table) => {
    if (filters.implicitOnly && !table.is_implicit) return false;
    if (filters.sharedWritesOnly && !table.is_shared_write) return false;
    if (tokens.length === 0 || (erdFocus !== null && table.id === erdFocus)) return true;
    const haystack = haystacks?.get(table.id) ?? "";
    return tokens.every((token) => haystack.includes(token));
  });
}

/**
 * ERD 的搜索/风险条件用于选择焦点，不得把焦点周围的真实 FK 邻域裁成单节点。
 * core 已按 1–2 跳返回局部 ERD，这里只在同代返回结果中保留与焦点连通的 FK 表；
 * 左栏目录仍使用 `visibleDataTables`，因此可以只显示搜索命中项。
 */
function tablesForProjectionSlice(
  view: DataModelProjection,
  filters: DataModelSliceFilters,
): DataTableNode[] {
  const matched = visibleDataTables(view, filters);
  if (view.mode !== "erd" || !view.focus_table) return matched;
  const keptIds = new Set(matched.map((table) => table.id));
  const focus = findDataTable(view.tables, view.focus_table);
  if (!focus) return matched;
  keptIds.add(focus.id);
  let frontier = new Set([focus.id]);
  for (let depth = 0; depth < view.erd_hops && frontier.size > 0; depth += 1) {
    const next = new Set<string>();
    for (const edge of view.edges) {
      if (edge.relation !== "foreign_key") continue;
      const linked = frontier.has(edge.src) ? edge.dst : frontier.has(edge.dst) ? edge.src : null;
      if (!linked || keptIds.has(linked) || !view.tables.some((table) => table.id === linked)) continue;
      next.add(linked);
    }
    for (const id of next) keptIds.add(id);
    frontier = next;
  }
  return view.tables.filter((table) => keptIds.has(table.id));
}

interface RebuiltSummary {
  total_tables: number;
  shared_write_count: number;
  implicit_count: number;
  single_owner_count: number;
  read_only_count: number;
  foreign_key_count: number;
}

/** 与 core `summarize` 完全相同的计数口径，只在切片后的表/外键集合上重算。 */
function summarizeSliced(tables: readonly DataTableNode[], foreignKeyEdges: number): RebuiltSummary {
  const summary: RebuiltSummary = {
    total_tables: tables.length,
    shared_write_count: 0,
    implicit_count: 0,
    single_owner_count: 0,
    read_only_count: 0,
    foreign_key_count: foreignKeyEdges,
  };
  for (const table of tables) {
    if (table.ownership_status === "single_owner") summary.single_owner_count += 1;
    else if (table.ownership_status === "read_only") summary.read_only_count += 1;
    if (table.is_shared_write) summary.shared_write_count += 1;
    if (table.is_implicit) summary.implicit_count += 1;
  }
  return summary;
}

/**
 * 与 core `containers_for` 相同口径重算业务模块容器：只保留切片后仍有真实读写边的模块组，
 * 读表数、写表数、共写表数、参与方数全部按切片后的边/表重算，不残留全量容器的旧数字。
 */
function containersForSliced(
  view: Pick<DataModelProjection, "containers">,
  tables: readonly DataTableNode[],
  parties: readonly DataPartyNode[],
  edges: readonly DataModelEdge[],
): DataModelProjection["containers"] {
  const sideById = new Map<string, string>();
  for (const party of parties) sideById.set(party.id, party.container_id);
  const sharedIds = new Set(tables.filter((table) => table.is_shared_write).map((table) => table.id));
  const templateById = new Map(view.containers.map((container) => [container.id, container]));

  interface Bucket {
    path: string;
    label: string;
    reads: Set<string>;
    writes: Set<string>;
    parties: Set<string>;
  }
  const buckets = new Map<string, Bucket>();
  for (const edge of edges) {
    if (edge.relation !== "reads_table" && edge.relation !== "writes_table") continue;
    const containerId = sideById.get(edge.src);
    if (!containerId) continue;
    const template = templateById.get(containerId);
    if (!template) continue;
    let bucket = buckets.get(containerId);
    if (!bucket) {
      bucket = { path: template.path, label: template.label, reads: new Set(), writes: new Set(), parties: new Set() };
      buckets.set(containerId, bucket);
    }
    bucket.parties.add(edge.src);
    if (edge.relation === "reads_table") bucket.reads.add(edge.dst);
    else bucket.writes.add(edge.dst);
  }

  return [...buckets.entries()]
    .map(([id, bucket]) => {
      const union = new Set([...bucket.reads, ...bucket.writes]);
      const sharedWriteCount = [...bucket.writes].filter((tableId) => sharedIds.has(tableId)).length;
      return {
        id,
        label: bucket.label,
        path: bucket.path,
        table_count: union.size,
        read_table_count: bucket.reads.size,
        write_table_count: bucket.writes.size,
        shared_write_count: sharedWriteCount,
        party_count: bucket.parties.size,
      };
    })
    .sort((left, right) => left.path.localeCompare(right.path) || left.id.localeCompare(right.id));
}

/**
 * 把 core 同代返回的 `DataModelView` 按纯前端条件切片。
 *
 * 不做任何新增/猜测：所有表、参与方、容器、边都来自原投影；外键只在两端表都保留时保留，
 * 读/写边只在表与对应 side 的参与方都保留时保留。无筛选时原样返回 `view`（引用稳定）。
 */
export function sliceDataModelView(
  view: DataModelProjection,
  filters: DataModelSliceFilters,
): DataModelProjection {
  if (isIdentitySlice(filters)) return view;

  const tables = tablesForProjectionSlice(view, filters);
  const keptTableIds = new Set(tables.map((table) => table.id));

  const candidateEdges = view.edges.filter((edge) => {
    if (edge.relation === "foreign_key") return keptTableIds.has(edge.src) && keptTableIds.has(edge.dst);
    if (edge.relation === "reads_table" || edge.relation === "writes_table") return keptTableIds.has(edge.dst);
    return false;
  });

  const linkedPartyKeys = new Set<string>();
  for (const edge of candidateEdges) {
    if (edge.relation === "reads_table") linkedPartyKeys.add(`reader|${edge.src}`);
    else if (edge.relation === "writes_table") linkedPartyKeys.add(`writer|${edge.src}`);
  }
  const parties = view.parties.filter((party) => linkedPartyKeys.has(`${party.side}|${party.id}`));
  const keptPartySideIds = new Set(parties.map((party) => `${party.side}|${party.id}`));

  const edges = candidateEdges.filter((edge) => {
    if (edge.relation === "foreign_key") return true;
    const side = edge.relation === "reads_table" ? "reader" : "writer";
    return keptPartySideIds.has(`${side}|${edge.src}`);
  });
  const fkCount = edges.filter((edge) => edge.relation === "foreign_key").length;
  const containers = containersForSliced(view, tables, parties, edges);

  return {
    ...view,
    summary: summarizeSliced(tables, fkCount),
    containers,
    tables,
    parties,
    edges,
    // 前端切片不再二次限量；core 上游若已因 limit 截断，truncated 与提示原样保留。
    total_count: tables.length,
    hints: [...view.hints],
  };
}

/**
 * 解析当前焦点表（画布高亮、画布头胶囊、左栏选中行、右栏表档案共用同一函数）：
 * - 显式给了 `focusTableId` 时只认它（不在当前切片里则返回 null，绝不擅自换另一张表）；
 * - 未给时退回 core 投影的 `focus_table`（ERD 自动焦点）；
 * - 两者皆无返回 null（所有权全景尚未选中表）。
 */
export function resolveFocusTable(
  view: Pick<DataModelProjection, "tables" | "focus_table"> | null,
  focusTableId: string | null | undefined,
): DataTableNode | null {
  if (!view) return null;
  const explicit = (focusTableId ?? "").trim();
  if (explicit) return findDataTable(view.tables, explicit);
  if (view.focus_table) return findDataTable(view.tables, view.focus_table);
  return null;
}

export interface TablePartyEntry {
  party: DataPartyNode;
  edge: DataModelEdge;
  site: { file: string; line: number };
}

/** 精确到「这张表」的读写发生位置：优先 (src, dst, relation) 对应的边 file:line。 */
export function partySiteForTable(
  view: Pick<DataModelProjection, "edges">,
  table: Pick<DataTableNode, "id">,
  party: Pick<DataPartyNode, "side" | "id" | "file" | "line" | "site_line">,
): { file: string; line: number } {
  const relation = party.side === "reader" ? "reads_table" : "writes_table";
  const exact = view.edges.find(
    (edge) => edge.relation === relation && edge.src === party.id && edge.dst === table.id,
  );
  if (exact) {
    return { file: exact.file ?? party.file, line: exact.line > 0 ? exact.line : party.site_line || party.line };
  }
  return { file: party.file, line: party.site_line > 0 ? party.site_line : party.line };
}

/** 参与方在这张表上的 Inspector 节点（证据定位到该表的真实读写行）。 */
export function inspectorFromTableParty(
  entry: TablePartyEntry,
): InspectorNode {
  const { party, site } = entry;
  return {
    id: party.id,
    label: party.label,
    kind: party.kind,
    file: site.file,
    line: site.line,
    end_line: site.line,
  };
}

/**
 * 当前表的写方与读方清单：只统计经 `writes_table`/`reads_table` 边真实连到该表的参与方。
 * 同一函数既读又写会分别出现在写方与读方，各自带本表上的读写发生行。
 */
export function tableWritersAndReaders(
  view: Pick<DataModelProjection, "parties" | "edges">,
  table: Pick<DataTableNode, "id">,
): { writers: TablePartyEntry[]; readers: TablePartyEntry[] } {
  const writers: TablePartyEntry[] = [];
  const readers: TablePartyEntry[] = [];
  const seenWriters = new Set<string>();
  const seenReaders = new Set<string>();
  for (const edge of view.edges) {
    if (edge.dst !== table.id) continue;
    const side = edge.relation === "writes_table"
      ? "writer"
      : edge.relation === "reads_table"
        ? "reader"
        : null;
    if (!side) continue;
    const party = view.parties.find((item) => item.side === side && item.id === edge.src);
    if (!party) continue;
    const site = partySiteForTable(view, table, party);
    const key = `${party.container_id}|${party.id}`;
    if (side === "writer" && !seenWriters.has(key)) {
      seenWriters.add(key);
      writers.push({ party, edge, site });
    } else if (side === "reader" && !seenReaders.has(key)) {
      seenReaders.add(key);
      readers.push({ party, edge, site });
    }
  }
  return { writers, readers };
}

/**
 * 把 `columns_summary` 拆成单列条目；按括号深度忽略 `decimal(10,2)` 内部逗号。
 * 隐式表或缺列摘要返回空数组（UI 整节不占位）。
 */
export function parseTableColumns(
  table: Pick<DataTableNode, "columns_summary" | "is_implicit">,
): string[] {
  const text = table.columns_summary?.trim();
  if (!text || table.is_implicit) return [];
  const columns: string[] = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (char === "(" || char === "[") depth += 1;
    else if (char === ")" || char === "]") depth = Math.max(0, depth - 1);
    else if (char === "," && depth === 0) {
      const item = text.slice(start, index).trim();
      if (item) columns.push(item);
      start = index + 1;
    }
  }
  const tail = text.slice(start).trim();
  if (tail) columns.push(tail);
  return columns;
}

export interface TableForeignKeyNeighbor {
  /** `out`：本表外键指向父表；`in`：其它子表通过外键引用本表。 */
  direction: "out" | "in";
  edge: DataModelEdge;
  neighborId: string;
  neighborLabel: string;
  /** 邻表节点若在当前切片内则带出，供 Inspector 取完整定义位置。 */
  neighbor: DataTableNode | null;
}

/** 当前表的真实外键邻接（只认 `foreign_key` 边，从 view.edges 推导，不臆造邻接关系）。 */
export function tableForeignKeys(
  view: Pick<DataModelProjection, "tables" | "edges">,
  table: Pick<DataTableNode, "id">,
): TableForeignKeyNeighbor[] {
  const result: TableForeignKeyNeighbor[] = [];
  const seen = new Set<string>();
  for (const edge of view.edges) {
    if (edge.relation !== "foreign_key") continue;
    const direction = edge.src === table.id ? "out" : edge.dst === table.id ? "in" : null;
    if (!direction) continue;
    const neighborId = direction === "out" ? edge.dst : edge.src;
    const dedupeKey = `${direction}|${neighborId}|${edge.file ?? ""}:${edge.line}`;
    if (seen.has(dedupeKey)) continue;
    seen.add(dedupeKey);
    const neighbor = findDataTable(view.tables, neighborId);
    result.push({
      direction,
      edge,
      neighborId,
      neighborLabel: neighbor?.label ?? neighborId.replace(/^table:/, ""),
      neighbor,
    });
  }
  return result;
}

/** 表在「表档案」里的 `PathEdge` 证据（外键定义处跳转用）。 */
export function pathEdgeFromDataModelEdge(edge: DataModelEdge): PathEdge {
  return {
    src: edge.src,
    dst: edge.dst,
    relation: edge.relation,
    confidence: edge.confidence,
    line: edge.line,
    ...(edge.file === undefined ? {} : { file: edge.file }),
  };
}

export function inspectorForTable(table: DataTableNode): InspectorNode {
  return inspectorFromTable(table);
}

export function recipeWithDataSearch(recipe: ViewRecipe, search: string): ViewRecipe {
  return { ...recipe, dataSearch: search };
}

/** 风险互斥：开启多域共写时关闭隐式表。 */
export function recipeWithDataSharedWrites(recipe: ViewRecipe, enabled: boolean): ViewRecipe {
  return {
    ...recipe,
    dataSharedWritesOnly: enabled,
    ...(enabled ? { dataImplicitOnly: false } : {}),
  };
}

/** 风险互斥：开启隐式表时关闭多域共写。 */
export function recipeWithDataImplicitOnly(recipe: ViewRecipe, enabled: boolean): ViewRecipe {
  return {
    ...recipe,
    dataImplicitOnly: enabled,
    ...(enabled ? { dataSharedWritesOnly: false } : {}),
  };
}

export function recipeWithDataFocusTable(recipe: ViewRecipe, table: DataTableNode | null): ViewRecipe {
  return {
    ...recipe,
    dataFocusTable: table?.id ?? null,
    ...(table && recipe.dataMode === "erd"
      ? { dataErdHops: recipe.dataErdHops === 2 ? 2 : 1 }
      : {}),
  };
}

/** 清空所有筛选（含纯前端搜索/隐式芯片与遗留 scope），保留当前 dataMode/dataErdHops。 */
export function resetDataModelFilters(recipe: ViewRecipe): ViewRecipe {
  return {
    ...recipe,
    dataSearch: "",
    dataImplicitOnly: false,
    dataSharedWritesOnly: false,
    dataFocusTable: null,
    dataScope: null,
  };
}

/** 解析选项 dirty 只看两个解析开关；目录搜索、模式、焦点表都不算抽屉改动。 */
export function dataParseOptionsDirty(
  recipe: Pick<ViewRecipe, "dataHideTests"> & Partial<Pick<ViewRecipe, "dataSearch" | "dataImplicitOnly">>,
  filters: Pick<ViewFilters, "extracted_only">,
): boolean {
  return recipe.dataHideTests !== DATA_DEFAULTS.dataHideTests || filters.extracted_only;
}

export function resetDataParseOptions(
  recipe: ViewRecipe,
  filters: ViewFilters,
): { recipe: ViewRecipe; filters: ViewFilters } {
  return {
    recipe: { ...recipe, dataHideTests: DATA_DEFAULTS.dataHideTests },
    filters: { ...filters, extracted_only: false },
  };
}

/** 供表卡/档案复用的参与方 Inspector（与 shared 口径一致，供外部直接调用）。 */
export function inspectorForParty(view: Pick<DataModelProjection, "edges">, party: DataPartyNode): InspectorNode {
  return inspectorFromDataParty(view, party);
}
