/**
 * 数据模型视图（视图 9）的纯函数展示/过滤口径。
 *
 * 本文件包含:
 * - [`DATA_MODEL_NODE_BUDGET`]/[`DATA_MODEL_EDGE_BUDGET`]/[`dataActiveNodeCount`]/
 *   [`dataBudgetAssessment`] —柔性预算评估（架构画布同款：软护栏确认、硬护栏拒绝）;
 * - [`DATA_SOURCES`] —诚实空态里列出的真实支持数据源;
 * - [`dataTableKey`]/[`dataPartyKey`]/[`dataContainerKey`] —ELK 与 React Flow 的稳定节点 ID;
 * - [`dataEdgeLinks`] —把真实边解析成可布局端点（所有权只认读写边 + 表间外键，ERD 只认外键）;
 * - [`dataEdgeVisual`]/[`dataEdgeLabel`]/[`dataEdgeTitle`] —写边醒目实线 / 读边青蓝虚线 / 外键独立样式;
 * - [`ownershipStatusLabel`]/[`dataTableRisks`] —表卡状态与「多域共写 / 隐式表 / 仅定义」风险徽章;
 * - [`dataPartySite`]/[`inspectorFromTable`]/[`inspectorFromDataParty`]/[`pathEdgeFromDataEdge`]
 *   —Inspector 与源码定位（party 优先读写发生处、表定位 DDL/ORM、外键定位定义处）;
 * - [`hasDataFilters`]/[`dataEmptyState`] —区分「本仓没有数据库模型」与「被筛选排除」。
 *
 * 这些函数不依赖 React 或 ELK，便于直接用单测锁定口径。
 */

import type {
  DataModelEdge,
  DataModelView,
  DataPartyNode,
  DataTableNode,
  PathEdge,
  TableOwnershipStatus,
} from "../api/types";
import type { InspectorNode } from "../components/ui";
import type { ViewRecipe } from "../state/recipe";
import { budgetStatusOf, warnMessage, type BudgetAssessment } from "./budgetShared";
import { HARD_NODE_BUDGET } from "./expansion";

/**
 * 活跃节点软护栏：容器 + 表 + 参与方。
 *
 * 默认表预算 80 时，最坏情况约 80 表 + 160 参与方 + 少量容器；
 * 400 留出余量又不至于让 React Flow/ELK 进入不可交互的规模。
 * 软护栏以上不再直接拒绝渲染，而是给「仍然渲染」确认（与架构画布同款）；
 * 硬护栏复用架构画布的 [`HARD_NODE_BUDGET`]（1,200），以上才拒绝布局。
 */
export const DATA_MODEL_NODE_BUDGET = 400;
/** 活跃边软护栏：core 本身最多 4,000 条（MAX_DATA_EDGES），这里在布局前再收一道；边只提示不拦停。 */
export const DATA_MODEL_EDGE_BUDGET = 2_000;

/** 本仓不扫描数据库时，诚实空态明确列出的受支持数据源（与 core 提示一致）。 */
export const DATA_SOURCES: readonly string[] = [
  ".sql DDL / 迁移脚本（CREATE TABLE、FOREIGN KEY）",
  "Diesel schema.rs（table! / joinable!）",
  "Prisma .prisma（model / @relation）",
  "SQLAlchemy 模型（__tablename__ / ForeignKey）",
  "源码嵌入式 SQL（关键字预筛 → 占位符归一化 → AST 校验）",
];

/** 所有权模式下表卡所在的「数据表列」复合容器 ID。 */
export const DATA_TABLE_COLUMN_ID = "data:table-column";

/** 表节点 ID 直接复用规范表 ID（`table:<name>`），与参与方命名空间不冲突。 */
export function dataTableKey(table: Pick<DataTableNode, "id"> | string): string {
  return typeof table === "string" ? table : table.id;
}

/**
 * 参与方节点 ID：按「所在业务模块容器 + 函数/文件 ID」唯一。
 *
 * 同一个函数既读又写同一张表时，core 会同时给出 reader 与 writer 两个参与方；
 * 这里刻意不把 side 放进 key —— 视图把它们合成一张卡（读·写角标），
 * 读边/写边各自保留自己的关系与颜色。容器参与 key 是因为不同模块里可能有同名函数。
 */
export function dataPartyKey(party: Pick<DataPartyNode, "container_id" | "id">): string {
  return `party:${party.container_id}|${party.id}`;
}

/** 合并后的读写参与方：同一函数既读又写时只有一张卡。 */
export interface MergedDataParty {
  /** React Flow/ELK 节点 ID。 */
  key: string;
  /** 决定角标、Inspector 与排序的主参与方（优先写侧）。 */
  primary: DataPartyNode;
  /** 该卡覆盖的方向（`["reader","writer"]` 表示读写合一）。 */
  sides: DataPartyNode["side"][];
  /** 原始参与方记录（每条带着自己的 `file`/`site_line`）。 */
  parties: DataPartyNode[];
}

/**
 * 按 [`dataPartyKey`] 合并参与方，保留 core 给出的确定性顺序。
 *
 * 以前同一个函数既读又写同一张表会渲染成「读 READ」「写 WRITE」两张同名卡片，
 * 看起来像两个实体；合并后角标同时显示，读边/写边仍各自连线。
 */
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

/** 业务模块复合容器；加前缀避免与 `container:<group>` 原始 ID 撞名。 */
export function dataContainerKey(containerId: string): string {
  return `module:${containerId}`;
}

export interface DataEdgeLink {
  /** ELK/React Flow 边 ID；保留原始 edges 数组中的索引，便于回取 route。 */
  id: string;
  edge: DataModelEdge;
  source: string;
  target: string;
}

/**
 * 把数据模型边解析成可布局的端点。
 *
 * 只有两端都真实存在于本次投影的 `tables`/`parties` 里的边才进入布局：
 * 不画悬空线，也不会混用上一轮布局的旧容器。
 *
 * - Ownership：`reads_table`（reader → 表）与 `writes_table`（writer → 表），
 *   外加两端都是表的 `foreign_key`（子表 → 父表）；
 * - Erd：只保留 `foreign_key`，读写参与方不进入 ERD（core 在 ERD 下也不输出 parties）。
 */
export function dataEdgeLinks(
  view: Pick<DataModelView, "mode" | "tables" | "parties" | "edges">,
): DataEdgeLink[] {
  const tables = new Set(view.tables.map((table) => dataTableKey(table)));
  const parties = new Set(view.parties.map((party) => dataPartyKey(party)));
  const links: DataEdgeLink[] = [];
  view.edges.forEach((edge, index) => {
    if (edge.relation === "foreign_key") {
      if (!tables.has(edge.src) || !tables.has(edge.dst)) return;
      links.push({ id: `e${index}`, edge, source: edge.src, target: edge.dst });
      return;
    }
    if (view.mode === "erd") return;
    if (edge.relation !== "reads_table" && edge.relation !== "writes_table") return;
    // 用「关系对应的那一侧参与方」定位端点：同一个函数可能既有读边又有写边，
    // 但它们现在共用同一张合并卡片，边各自指向它。
    const side = edge.relation === "reads_table" ? "reader" : "writer";
    const party = view.parties.find((item) => item.id === edge.src && item.side === side);
    if (!party) return;
    const source = dataPartyKey(party);
    if (!parties.has(source) || !tables.has(edge.dst)) return;
    links.push({ id: `e${index}`, edge, source, target: edge.dst });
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

/**
 * 边样式：写边醒目实线、读边青蓝虚线、外键独立细线。
 *
 * 线身与箭头都由 `ElkOrthogonalEdge` + `arrowGeometry` 绘制（不用 `markerEnd`）：
 * `splitArrowEnd` 会把线身收在箭头根部，所以加粗的写边不会盖住箭头。
 * `INFERRED` 边只用透明度区分，不把写边改成虚线（那会与读边语义混淆）。
 */
export function dataEdgeVisual(edge: Pick<DataModelEdge, "relation" | "confidence">): DataEdgeVisual {
  const inferred = edge.confidence === "INFERRED";
  switch (edge.relation) {
    case "writes_table":
      return {
        stroke: "var(--data-write)",
        strokeWidth: 2.8,
        arrow: "filled",
        opacity: inferred ? 0.82 : 1,
      };
    case "reads_table":
      return {
        stroke: "var(--data-read)",
        strokeWidth: 1.6,
        strokeDasharray: "7 4",
        arrow: "filled",
        opacity: inferred ? 0.78 : 1,
      };
    default:
      return {
        stroke: "var(--data-fk)",
        strokeWidth: 1.3,
        arrow: "hollow",
        opacity: inferred ? 0.72 : 0.95,
      };
  }
}

export function dataEdgeLabel(edge: Pick<DataModelEdge, "relation" | "confidence">): string {
  const inferred = edge.confidence === "INFERRED" ? "·推断" : "";
  switch (edge.relation) {
    case "writes_table":
      return `写${inferred}`;
    case "reads_table":
      return `读${inferred}`;
    default:
      return `FK${inferred}`;
  }
}

export function dataEdgeTitle(edge: DataModelEdge): string {
  const action = edge.relation === "writes_table"
    ? "写入表"
    : edge.relation === "reads_table"
      ? "读取表"
      : "外键（子表 → 父表）";
  const evidence = edge.file ? ` · ${edge.file}:${edge.line}` : "";
  return `${action} · ${edge.src} → ${edge.dst}${evidence}`;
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

/**
 * 表卡的风险徽章（可同时出现多条）。
 *
 * 隐式表同时也是多域共写时，**两条风险都必须返回**：core 的枚举状态只能取一个，
 * 但 `is_shared_write`/`writer_groups` 与 `is_implicit` 是独立事实，UI 不能丢其中一条。
 * `read_only` 且 `read_count === 0` 单独标注「仅定义·未发现读写」，与普通只读区分。
 */
export function dataTableRisks(
  table: Pick<
    DataTableNode,
    "is_shared_write" | "is_implicit" | "ownership_status" | "read_count" | "writer_groups"
  >,
): DataTableRisk[] {
  const risks: DataTableRisk[] = [];
  if (table.is_shared_write) {
    const groups = table.writer_groups.length;
    risks.push({
      kind: "shared_write",
      label: `⚠ 多域共写（${groups} 域）`,
      title: groups > 0
        ? `被 ${groups} 个顶层业务分组同时写入：${table.writer_groups.join(", ")}`
        : `被 ${groups} 个顶层业务分组同时写入`,
    });
  }
  if (table.is_implicit) {
    risks.push({
      kind: "implicit",
      label: "隐式表·无DDL/ORM",
      title: "代码里有读写，但仓库里没有扫描到 DDL/ORM 表定义（链接阶段物化的占位表）",
    });
  }
  if (
    !table.is_implicit
    && !table.is_shared_write
    && table.ownership_status === "read_only"
    && table.read_count === 0
  ) {
    risks.push({
      kind: "definition_only",
      label: "仅定义·未发现读写",
      title: "扫描到了表定义，但业务代码里还没有任何 reads_table/writes_table 边",
    });
  }
  return risks;
}

/** 表卡的读/写摘要：`读 N / 写 M · 写入分组 K`。 */
export function dataTableUsage(
  table: Pick<DataTableNode, "read_count" | "write_count" | "writer_groups">,
): string {
  return `读 ${table.read_count} / 写 ${table.write_count} · 写入分组 ${table.writer_groups.length}`;
}

/**
 * 参与方的源码定位：优先读/写发生处。
 *
 * `site_line` 是触发这条参与关系的边位置（真实读写处），定义行只是退路；
 * 边自带的 `file` 优先于节点定义文件，避免跨文件读写把 Inspector 指到错误位置。
 */
export function dataPartySite(
  view: Pick<DataModelView, "edges">,
  party: Pick<DataPartyNode, "side" | "id" | "file" | "line" | "site_line">,
): { file: string; line: number } {
  const relation = party.side === "reader" ? "reads_table" : "writes_table";
  const edge = view.edges.find(
    (candidate) => candidate.relation === relation && candidate.src === party.id,
  );
  const line = edge && edge.line > 0
    ? edge.line
    : party.site_line > 0
      ? party.site_line
      : party.line;
  return { file: edge?.file ?? party.file, line };
}

/** 表 Inspector：定位 DDL/ORM 定义所在的 `file:line`。 */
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

/** 参与方 Inspector：优先读写发生处（`site_line`）。 */
export function inspectorFromDataParty(
  view: Pick<DataModelView, "edges">,
  party: DataPartyNode,
): InspectorNode {
  const site = dataPartySite(view, party);
  return {
    id: party.id,
    label: party.label,
    kind: party.kind,
    file: site.file,
    line: site.line,
    end_line: site.line,
  };
}

/** 数据模型边 → 现有 Inspector 的 `PathEdge` 证据形状（外键边定位定义处）。 */
export function pathEdgeFromDataEdge(edge: DataModelEdge): PathEdge {
  return {
    src: edge.src,
    dst: edge.dst,
    relation: edge.relation,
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
  /** core 给出的原始口径说明（焦点候选、过滤建议等）。 */
  hints: string[];
  /** 只有 `no_source` 才列出受支持的数据源。 */
  sources: readonly string[];
}

type DataEmptyInput = Pick<DataModelView, "hints" | "total_count" | "tables">;
type DataFilterInput = Pick<
  ViewRecipe,
  "dataFocusTable" | "dataScope" | "dataSharedWritesOnly"
>;

/** 数据模型「重置筛选」的基准值；与 recipe 默认值保持一致，左栏与空态共用。 */
export const DATA_DEFAULTS = {
  dataMode: "ownership",
  dataFocusTable: null,
  dataScope: null,
  dataSharedWritesOnly: false,
  dataErdHops: 1,
  dataLimit: 80,
  dataHideTests: true,
} as const;

/** 是否设置了任何数据模型筛选（用于区分「没有数据源」与「筛掉了」两种空态）。 */
export function hasDataFilters(recipe: DataFilterInput): boolean {
  return (recipe.dataFocusTable ?? "").trim().length > 0
    || (recipe.dataScope ?? "").trim().length > 0
    || recipe.dataSharedWritesOnly;
}

/**
 * 空投影的原因归类（`null` = 有内容可画）。
 *
 * 唯一事实来源是 core 的 `hints`：它已经区分「一个表都没扫到」「全部被 filters 排除」
 * 「焦点表不存在/被排除」。`hints` 未覆盖时才退回本地筛选状态，绝不猜。
 */
export function dataEmptyState(view: DataEmptyInput, recipe: DataFilterInput): DataEmptyState | null {
  if (view.total_count > 0 && view.tables.length > 0) return null;
  const hints = [...view.hints];
  const joined = hints.join("\n");
  const focus = (recipe.dataFocusTable ?? "").trim();
  if (joined.includes("焦点表")) {
    return {
      kind: "focus_missing",
      title: `焦点表 ${focus || "（未归一）"} 不在当前投影里`,
      detail: "核心没有找到这张表，也绝不会擅自换成另一张表；请从下面的候选里选一张，或清空焦点回到自动选择。",
      hints,
      sources: [],
    };
  }
  if (joined.includes("没有扫描到数据库表") || joined.includes("未扫描到数据库")) {
    return {
      kind: "no_source",
      title: "当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作",
      detail: "数据模型视图只呈现真实抽取到的表定义、读写边与外键；这里不渲染占位表，也不伪造外键关系。",
      hints,
      sources: DATA_SOURCES,
    };
  }
  const filteredByHint = joined.includes("全部被 filters 排除")
    || joined.includes("过滤条件没有命中")
    || joined.includes("shared_writes_only");
  if (filteredByHint || hasDataFilters(recipe)) {
    const applied: string[] = [];
    if (focus) applied.push(`焦点 ${focus}`);
    if ((recipe.dataScope ?? "").trim()) applied.push(`scope ${(recipe.dataScope ?? "").trim()}`);
    if (recipe.dataSharedWritesOnly) applied.push("仅多域共写");
    return {
      kind: "filtered",
      title: "当前筛选条件下没有匹配的数据表",
      detail: applied.length > 0
        ? `已生效的筛选：${applied.join("、")}。放宽过滤后仍会请求真实的 /api/view/data 结果。`
        : "索引里扫描到了数据库表，但全部被过滤条件排除；放宽过滤后重试。",
      hints,
      sources: [],
    };
  }
  return {
    kind: "no_source",
    title: "当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作",
    detail: "数据模型视图只呈现真实抽取到的表定义、读写边与外键；这里不渲染占位表，也不伪造外键关系。",
    hints,
    sources: DATA_SOURCES,
  };
}

/**
 * 活跃节点数：ERD 只有表；Ownership 还有表列容器、读写参与方与模块容器。
 *
 * 参与方按 [`mergeDataParties`] 去重后计数：同一个函数既读又写同一张表时，
 * core 给出两条参与方记录，布局（`ownershipLayoutGraph`）与画布都只放一张卡，
 * 这里必须同口径，否则高估参与方数会误触发硬护栏、图例数字也高于实际。
 */
export function dataActiveNodeCount(
  view: Pick<DataModelView, "mode" | "tables" | "parties" | "containers">,
): number {
  if (view.mode === "erd") return view.tables.length;
  return view.tables.length + mergeDataParties(view.parties).length + view.containers.length + 1;
}

/** 柔性预算评估：软护栏以上给 warn（可「仍然渲染」），硬护栏（架构画布同款 1,200 节点）以上才 block。 */
export function dataBudgetAssessment(
  view: Pick<DataModelView, "mode" | "tables" | "parties" | "containers" | "edges">,
): BudgetAssessment {
  const nodes = dataActiveNodeCount(view);
  const nodeStatus = budgetStatusOf(nodes, DATA_MODEL_NODE_BUDGET, HARD_NODE_BUDGET);
  if (nodeStatus === "block") {
    return {
      status: "block",
      message: `活跃节点 ${nodes} 超过硬护栏 ${HARD_NODE_BUDGET}；`
        + "请用 scope / shared_writes_only 收窄范围或降低 limit，这里不渲染这张图。",
    };
  }
  const details: string[] = [];
  if (nodeStatus === "warn") {
    details.push(`活跃节点 ${nodes}（建议上限 ${DATA_MODEL_NODE_BUDGET}）`);
  }
  // 边没有硬护栏：core 侧已在 MAX_DATA_EDGES(=4,000) 封顶，超 2,000 只提示不拦停。
  if (view.edges.length > DATA_MODEL_EDGE_BUDGET) {
    details.push(`表关系边 ${view.edges.length}（建议上限 ${DATA_MODEL_EDGE_BUDGET}）`);
  }
  if (details.length === 0) return { status: "allow", message: null };
  return {
    status: "warn",
    message: warnMessage(details, "可仍以当前规模渲染，或用 scope / shared_writes_only 收窄范围。"),
  };
}