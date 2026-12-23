/**
 * 平级一等视图「数据模型」(`ViewKind = "data_model"`) 的主画布门面。
 *
 * 本文件包含:
 * - [`DataModelView`] —拥有所有权（业务模块复合容器 + 真实读写函数卡 ↔ 数据表卡）与局部 ERD
 *   （焦点表 1–2 跳外键邻域）的真实 core 投影；通过 `onDataData(view | null)` 把同代 core 投影
 *   上报给装配层，左栏/右栏与本画布调用同一纯函数 `sliceDataModelView` 切片，保证图、目录、计数同口径；
 * - [`DataEmptyPanel`] —诚实空态（本仓无数据库资产 / 筛选后为空 / 焦点缺失），不渲染空 ReactFlow；
 * - 卡片组件 `ContainerCard` / `PartyCard` / `TableCard` / `TableColumnCard`。
 *
 * 硬约束:
 * - 不接收 `onMode`/`onView`，不依赖其它视图的模式状态；不内嵌左目录或右档案；
 * - ELK 只在 Worker 运行（`useElkLayout` + `dataModelLayoutGraph`），公共舞台只用 `GraphStage`；
 * - ownership 模式下 `dataFocusTable` 只驱动前端高亮/选中/档案，不把 core 请求收敛成单表所有权；
 *   ERD 模式下才把 `dataFocusTable` 传给 core 的 `focus_table` 以展开对应局部邻域；
 * - 复合容器 `sections` 坐标链路与 `elevateNodesOnSelect={false}` 保持既有约束；线身/箭头统一由
 *   `ElkOrthogonalEdge` 绘制；视口只在布局身份变化时全图适配一次，焦点表定位由 `FocusTableViewport` 完成。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  useReactFlow,
  useStore,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { dataModelParams } from "../../state/params";
import type {
  DataClient,
  DataContainer,
  DataModelEdge,
  DataModelView as DataModelProjection,
  DataPartyNode,
  DataTableNode,
  PathEdge,
} from "../../api/types";
import { Button } from "../../components/base/Button";
import { BudgetConfirm } from "../../components/base/BudgetConfirm";
import { dataModelFitIdentity } from "../../components/base/dataModelFit";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { DATA_MODEL_LEGEND_ITEMS } from "../../components/base/legendItems";
import { DirectedHandles, GraphStage } from "../../components/shell/GraphStage";
import {
  MetricsPopover,
  ViewContextChip,
  ViewContextPath,
  ViewShell,
} from "../../components/shell/ViewShell";
import { useData } from "../../hooks/useData";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import {
  DATA_TABLE_SIZE,
  DATA_TABLE_SIZE_ERD,
  dataModelLayoutGraph,
  dataModelLayoutOptions,
} from "../../layout/dataModelGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import type { ViewRecipe } from "../../state/recipe";
import { budgetGate } from "../../shared/budgetShared";
import {
  DATA_TABLE_COLUMN_ID,
  dataActiveNodeCount,
  dataBudgetAssessment,
  dataContainerKey,
  dataEdgeLabel,
  dataEdgeLinks,
  dataEdgeTitle,
  dataEdgeVisual,
  dataEmptyState,
  dataPartySite,
  dataTableRisks,
  inspectorFromDataParty,
  inspectorFromTable,
  mergeDataParties,
  ownershipStatusLabel,
  pathEdgeFromDataEdge,
  type DataEmptyState,
} from "../../shared/dataModelShared";
import { kindIcon, nodeKindLabel, shortPath, type InspectorNode } from "../../shared/ui";
import {
  dataSliceFilters,
  resetDataModelFilters,
  resolveFocusTable,
  sliceDataModelView,
} from "./dataModelSlice";

type ContainerNode = Node<{ container: DataContainer } & Record<string, unknown>, "dataContainer">;
type TableColumnNode = Node<
  { tableCount: number; foreignKeyCount: number } & Record<string, unknown>,
  "dataTableColumn"
>;
interface PartySides {
  sides: DataPartyNode["side"][];
  sites: Array<{ side: DataPartyNode["side"]; file: string; line: number }>;
}
type PartyNode = Node<
  { party: DataPartyNode; site: { file: string; line: number } } & PartySides & Record<string, unknown>,
  "dataParty"
>;
type TableNode = Node<
  {
    table: DataTableNode;
    erd: boolean;
    focused: boolean;
    onExpandErd(table: DataTableNode, hops: number): void;
  } & Record<string, unknown>,
  "dataTable"
>;
type GraphNode = Node<Record<string, unknown>>;
type DataFlowEdge = Edge<RoutedEdgeData>;

function ContainerCard({ data }: NodeProps<ContainerNode>) {
  const container = data.container;
  return (
    <div className="business-container data-container-card">
      <strong title={container.path}>{container.label}</strong>
      <span>
        {container.table_count} 表 · 读 {container.read_table_count} / 写 {container.write_table_count}
      </span>
      <small>{container.party_count} 读写方</small>
      {container.shared_write_count > 0 && (
        <small className="data-container-risk">⚠ {container.shared_write_count} 张共写表</small>
      )}
    </div>
  );
}

function TableColumnCard({ data }: NodeProps<TableColumnNode>) {
  return (
    <div className="business-container data-table-column-card">
      <strong>数据表列</strong>
      <span>{data.tableCount} 张表 · FK {data.foreignKeyCount}</span>
      <small>数据表集中在此；卡片可展开 1–2 跳外键关系图</small>
    </div>
  );
}

function PartyCard({ data, selected }: NodeProps<PartyNode>) {
  const party = data.party;
  const site = data.site;
  const sides = data.sides.length > 0 ? data.sides : [party.side];
  const where = data.sites.length > 1
    ? data.sites.map((item) => `${item.side === "reader" ? "读" : "写"} ${shortPath(item.file, 26)}:${item.line}`)
    : [`${shortPath(site.file, 26)}:${site.line}`];
  return (
    <div className={`data-party-card side-${party.side} ${selected ? "selected" : ""}`}>
      <DirectedHandles />
      <div className="card-kicker">
        {sides.map((side) => (
          <span key={side} className={`data-party-role side-${side}`}>
            {side === "reader" ? "读 READ" : "写 WRITE"}
          </span>
        ))}
        <span>{kindIcon(party.kind)} {nodeKindLabel(party.kind)}</span>
      </div>
      <div className="symbol-title"><strong title={party.label}>{party.label}</strong></div>
      <div className="card-path" title={data.sites.map((item) => `${item.side} ${item.file}:${item.line}`).join(" / ")}>
        {where.join(" · ")}
      </div>
    </div>
  );
}

function TableCard({ data, selected }: NodeProps<TableNode>) {
  const table = data.table;
  const risks = dataTableRisks(table);
  const implicit = table.is_implicit;
  const highlighted = selected || data.focused;
  return (
    <div
      className={`data-table-card status-${table.ownership_status} ${table.is_shared_write ? "is-shared-write" : ""} ${implicit ? "is-implicit" : ""} ${highlighted ? "selected" : ""} ${data.focused ? "is-focus-table" : ""}`}
      style={data.focused ? { outline: "2px solid var(--accent)", outlineOffset: 2 } : undefined}
    >
      <DirectedHandles />
      <div className="card-kicker">
        <span className="data-table-name" title={`${table.id} · DDL/ORM ${table.file}:${table.line}`}>
          {table.label}
        </span>
        <span className={`data-ownership status-${table.ownership_status}`}>
          {ownershipStatusLabel(table.ownership_status)}
        </span>
      </div>
      {data.erd && (
        <span className="data-hop-badge">{table.hop === 0 ? "焦点" : `${table.hop} 跳`}</span>
      )}
      {risks.length > 0 && (
        <div className="data-risks">
          {risks.map((risk) => (
            <span key={risk.kind} className={`data-badge risk-${risk.kind}`} title={risk.title}>
              {risk.label}
            </span>
          ))}
        </div>
      )}
      <div
        className={`data-columns ${table.columns_summary ? "" : "muted"}`}
        title={table.columns_summary ?? (implicit ? "代码里有读写，但仓库里没有 DDL/ORM 表定义" : "没有列摘要")}
      >
        {table.columns_summary ?? (implicit ? "无列摘要（隐式表）" : "无列摘要")}
      </div>
      <div className="data-table-meta tabular">
        <span>读 {table.read_count} / 写 {table.write_count}</span>
        <span>写入分组 {table.writer_groups.length}</span>
        <span>外键 ↑{table.foreign_key_out_count} ↓{table.foreign_key_in_count}</span>
      </div>
      <div className="data-table-foot">
        <span className="data-table-src" title={`${table.file}:${table.line}`}>
          {shortPath(table.file, 22)}:{table.line}
        </span>
        <span className="data-table-actions">
          <button
            type="button"
            className="data-expand nodrag"
            title={`以 ${table.label} 为焦点展开 1 跳外键`}
            onClick={(event) => {
              event.stopPropagation();
              data.onExpandErd(table, 1);
            }}
          >展开1跳ERD</button>
          <button
            type="button"
            className="data-expand nodrag"
            title={`以 ${table.label} 为焦点展开 2 跳外键`}
            onClick={(event) => {
              event.stopPropagation();
              data.onExpandErd(table, 2);
            }}
          >展开2跳ERD</button>
        </span>
      </div>
    </div>
  );
}

const nodeTypes = {
  dataContainer: ContainerCard,
  dataTableColumn: TableColumnCard,
  dataParty: PartyCard,
  dataTable: TableCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

/** 诚实空态：不渲染空画布假装成功；只提供重置筛选，不耦合跨视图调度回调。 */
export function DataEmptyPanel({
  state,
  recipe,
  onRecipe,
}: {
  state: DataEmptyState;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}) {
  return (
    <div className="data-empty">
      <div className="data-empty-head">
        <span className="eyebrow">
          {state.kind === "no_source" ? "暂无数据表资产" : state.kind === "focus_missing" ? "焦点表缺失" : "筛选后为空"}
        </span>
        <h3>{state.title}</h3>
        <p>{state.detail}</p>
      </div>
      {state.sources.length > 0 && (
        <section className="data-empty-section">
          <h4>支持的数据库来源</h4>
          <ul>{state.sources.map((source) => <li key={source}>{source}</li>)}</ul>
        </section>
      )}
      {state.hints.length > 0 && (
        <section className="data-empty-section">
          <h4>核心口径说明</h4>
          <ul className="data-hint-list">
            {state.hints.map((hint, index) => <li key={`${index}-${hint}`}>{hint}</li>)}
          </ul>
        </section>
      )}
      {state.kind !== "no_source" && (
        <div className="data-empty-actions">
          <Button variant="primary" onClick={() => onRecipe(resetDataModelFilters(recipe))}>重置筛选</Button>
        </div>
      )}
    </div>
  );
}

/**
 * 焦点表视口定位：布局就绪且焦点表变化时，把视口平滑聚焦到该表。
 * 只在 `tableId` / 焦点坐标变化时触发一次；用户之后手动缩放、平移或点 Fit 不会被反复抢视口。
 */
function FocusTableViewport({
  tableId,
  posX,
  posY,
}: {
  tableId: string | null;
  posX?: number;
  posY?: number;
}) {
  const { fitView } = useReactFlow();
  const ready = useStore((state) => (
    tableId !== null && state.width > 0 && state.height > 0 && state.nodeLookup.has(tableId)
  ));
  const lastKeyRef = useRef<string | null>(null);

  useEffect(() => {
    if (!tableId || !ready || posX === undefined || posY === undefined) return;
    const key = `${tableId}@${Math.round(posX)},${Math.round(posY)}`;
    if (lastKeyRef.current === key) return;
    lastKeyRef.current = key;
    // 让 LayoutFitController 的全图初次适配先结算，再聚焦焦点表。
    const timer = window.setTimeout(() => {
      void fitView({ nodes: [{ id: tableId }], padding: 0.35, maxZoom: 1.05, duration: 180 });
    }, 80);
    return () => window.clearTimeout(timer);
  }, [fitView, posX, posY, ready, tableId]);

  return null;
}

export interface DataModelViewProps {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  onImpact?(targetId: string): void;
  onBusinessEmpty?(empty: boolean): void;
  /** 将当前同代 core 投影上报给装配层供左栏与「表档案」共享（三栏各自经同一 `sliceDataModelView` 切片）。 */
  onDataData?(view: DataModelProjection | null): void;
}

export function DataModelView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onImpact,
  onBusinessEmpty,
  onDataData,
}: DataModelViewProps) {
  const implicitOnly = recipe.dataImplicitOnly === true;
  const params = useMemo(() => {
    const base = dataModelParams(recipe);
    return {
      ...base,
      // ownership 的焦点表只做前端高亮/档案聚焦；ERD 才把焦点表交给 core 展开局部邻域。
      focus_table: recipe.dataMode === "erd" ? recipe.dataFocusTable : null,
      // 隐式表筛选是纯前端切片；两枚风险芯片互斥，防御外部状态同时置 true。
      shared_writes_only: implicitOnly ? false : base.shared_writes_only,
    };
  }, [recipe, implicitOnly]);
  const paramsKey = useMemo(() => JSON.stringify(params), [params]);
  const query = useData(() => client.dataModel(params), [client, paramsKey]);
  const raw = query.data;

  const sliceFilters = useMemo(() => dataSliceFilters(recipe), [
    recipe.dataSearch,
    recipe.dataImplicitOnly,
    recipe.dataSharedWritesOnly,
  ]);
  const projected = useMemo(
    () => (raw ? sliceDataModelView(raw, sliceFilters) : null),
    [raw, sliceFilters],
  );

  // 向装配层同步同代 core 投影（loading/error 时为 null；搜索/隐式切片由各栏用同一纯函数派生，
  // 既不重发 core 请求，也不把「搜索 0 命中」误报成仓库没有数据表导致顶栏菜单灰掉），卸载时清空。
  useEffect(() => {
    onDataData?.(raw);
  }, [raw, onDataData]);
  useEffect(() => () => onDataData?.(null), [onDataData]);

  const coreEmpty = useMemo(
    () => (raw ? dataEmptyState(raw, recipe) : null),
    [raw, recipe],
  );
  const empty = useMemo<DataEmptyState | null>(() => {
    if (!projected) return null;
    if (coreEmpty) return coreEmpty;
    if (projected.tables.length > 0) return null;
    const applied: string[] = [];
    if ((recipe.dataSearch ?? "").trim()) applied.push(`搜索「${(recipe.dataSearch ?? "").trim()}」`);
    if (implicitOnly) applied.push("仅隐式表");
    if (recipe.dataSharedWritesOnly && !implicitOnly) applied.push("仅多域共写");
    return {
      kind: "filtered",
      title: "当前筛选条件下没有匹配的数据表",
      detail: applied.length > 0
        ? `已生效筛选：${applied.join("、")}。清空搜索或取消风险芯片即可恢复真实投影。`
        : "当前切片没有保留任何数据表；重置筛选后重新请求真实投影。",
      hints: [],
      sources: [],
    };
  }, [projected, coreEmpty, recipe.dataSearch, recipe.dataSharedWritesOnly, implicitOnly]);
  const hasEmpty = empty !== null;
  const noSource = coreEmpty?.kind === "no_source";

  useEffect(() => {
    onBusinessEmpty?.(noSource);
  }, [noSource, onBusinessEmpty]);

  const [fitRequest, setFitRequest] = useState(0);
  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const assessment = useMemo(() => (projected ? dataBudgetAssessment(projected) : null), [projected]);
  const [forcedData, setForcedData] = useState<DataModelProjection | null>(null);
  const gate = budgetGate(assessment, forcedData !== null && forcedData === projected);
  const budgetHolds = gate !== "render";

  const graph = useMemo(
    () => (projected && !budgetHolds && !hasEmpty && projected.tables.length > 0
      ? dataModelLayoutGraph(projected)
      : null),
    [hasEmpty, budgetHolds, projected],
  );
  const layoutOptions = useMemo(() => dataModelLayoutOptions(direction), [direction]);
  const layout = useElkLayout(graph, layoutOptions);
  const links = useMemo(() => (projected ? dataEdgeLinks(projected) : []), [projected]);
  const focusTable = useMemo(
    () => resolveFocusTable(projected, recipe.dataFocusTable),
    [projected, recipe.dataFocusTable],
  );
  const focusTableId = focusTable?.id ?? null;

  const expandErd = useCallback((table: DataTableNode, hops: number) => {
    const nextHops = hops === 2 ? 2 : 1;
    if (recipe.dataMode === "erd" && recipe.dataFocusTable === table.id && recipe.dataErdHops === nextHops) {
      return;
    }
    onRecipe({
      ...recipe,
      dataMode: "erd",
      dataFocusTable: table.id,
      dataErdHops: nextHops,
    });
  }, [onRecipe, recipe]);

  const baseNodes = useMemo<GraphNode[]>(() => {
    if (!projected || budgetHolds) return [];
    const erd = projected.mode === "erd";
    const result: GraphNode[] = [];
    const tableSize = erd ? DATA_TABLE_SIZE_ERD : DATA_TABLE_SIZE;
    const columnPosition = layout.positions[DATA_TABLE_COLUMN_ID];
    if (!erd) {
      for (const container of projected.containers) {
        const key = dataContainerKey(container.id);
        const position = layout.positions[key];
        if (!position) continue;
        result.push({
          id: key,
          type: "dataContainer",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          zIndex: 0,
          data: { container },
        });
      }
      if (columnPosition) {
        result.push({
          id: DATA_TABLE_COLUMN_ID,
          type: "dataTableColumn",
          position: { x: columnPosition.x, y: columnPosition.y },
          width: columnPosition.width,
          height: columnPosition.height,
          zIndex: 0,
          data: {
            tableCount: projected.tables.length,
            foreignKeyCount: projected.summary.foreign_key_count,
          },
        });
      }
    }
    for (const table of projected.tables) {
      const position = layout.positions[table.id];
      if (!position || (!erd && !columnPosition)) continue;
      const focused = focusTableId === table.id;
      result.push({
        id: table.id,
        type: "dataTable",
        position: { x: position.x, y: position.y },
        width: position.width || tableSize.width,
        height: position.height || tableSize.height,
        ...(erd ? {} : { parentId: DATA_TABLE_COLUMN_ID, extent: "parent" as const }),
        zIndex: focused ? 3 : 1,
        selected: focused,
        data: { table, erd, focused, onExpandErd: expandErd },
      });
    }
    if (!erd) {
      for (const merged of mergeDataParties(projected.parties)) {
        const primary = merged.primary;
        const position = layout.positions[merged.key];
        const parentKey = dataContainerKey(primary.container_id);
        if (!position || !layout.positions[parentKey]) continue;
        result.push({
          id: merged.key,
          type: "dataParty",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          parentId: parentKey,
          extent: "parent",
          zIndex: 2,
          data: {
            party: primary,
            site: dataPartySite(projected, primary),
            sides: merged.sides,
            sites: merged.parties.map((item) => ({ side: item.side, ...dataPartySite(projected, item) })),
          },
        });
      }
    }
    return result;
  }, [budgetHolds, expandErd, focusTableId, layout.positions, projected]);

  const baseEdges = useMemo<DataFlowEdge[]>(() => {
    if (!projected || budgetHolds) return [];
    const placed = new Set(baseNodes.map((node) => node.id));
    return links
      .filter((link) => placed.has(link.source) && placed.has(link.target))
      .map((link) => {
        const route = layout.edges[link.id];
        const visual = dataEdgeVisual(link.edge);
        return {
          id: link.id,
          type: "elk",
          source: link.source,
          target: link.target,
          data: {
            ...link.edge,
            ...(route ? { route } : {}),
            arrow: visual.arrow,
            labelClass: `edge-${link.edge.relation}`,
          },
          label: dataEdgeLabel(link.edge),
          className: `data-edge data-edge-${link.edge.relation}`,
          style: {
            stroke: visual.stroke,
            strokeWidth: visual.strokeWidth,
            opacity: visual.opacity,
            ...(visual.strokeDasharray ? { strokeDasharray: visual.strokeDasharray } : {}),
          },
        };
      });
  }, [baseNodes, budgetHolds, layout.edges, links, projected]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges);
  const { selectNode, clearSelection } = interaction;
  const lastSyncedFocusRef = useRef<string | null>(null);
  useEffect(() => {
    const previous = lastSyncedFocusRef.current;
    if (focusTableId === previous) return;
    lastSyncedFocusRef.current = focusTableId;
    if (focusTableId && baseNodes.some((node) => node.id === focusTableId)) {
      selectNode(focusTableId);
    } else if (previous !== null) {
      clearSelection();
    }
  }, [baseNodes, clearSelection, focusTableId, selectNode]);

  const fitIdentity = useMemo(
    () => (projected
      ? dataModelFitIdentity({
          mode: projected.mode,
          focusTable: projected.focus_table ?? recipe.dataFocusTable ?? null,
          hops: projected.erd_hops,
          nodes: baseNodes,
          direction,
        })
      : null),
    [baseNodes, direction, projected, recipe.dataFocusTable],
  );
  const resetLayout = interaction.resetLayout;
  const resetLayoutAndFit = useCallback(() => {
    resetLayout();
    setFitRequest((previous) => previous + 1);
  }, [resetLayout]);

  const focusPosition = focusTableId ? layout.positions[focusTableId] : undefined;
  const erd = projected?.mode === "erd";
  const partyCardCount = projected ? mergeDataParties(projected.parties).length : 0;
  const contextPath = projected ? (
    <div style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
      <ViewContextPath
        items={[
          { label: erd ? "外键关系图" : "读写所有权", title: "当前数据模型投影方式", current: !focusTable },
          ...(focusTable ? [{ label: focusTable.label, title: focusTable.id, current: true }] : []),
        ]}
      />
      {focusTable && (
        <ViewContextChip
          label={erd ? "焦点表" : "已选表"}
          value={focusTable.label}
          clearLabel="清除焦点表"
          onClear={() => onRecipe({ ...recipe, dataFocusTable: null })}
        />
      )}
    </div>
  ) : undefined;

  const summaryPill = projected && !noSource ? (
    <MetricsPopover
      title="数据模型摘要"
      summary={erd
        ? `${projected.tables.length} 表 · ${projected.summary.foreign_key_count} 外键 · ${projected.summary.shared_write_count} 共写`
        : `${projected.tables.length} 表 · ${partyCardCount} 读写方 · ${projected.summary.shared_write_count} 共写`}
      metrics={[
        { label: "当前切片表数", value: projected.tables.length, hint: "与左栏表目录、主画布表格严格同一口径" },
        { label: "多域共写风险", value: projected.summary.shared_write_count, hint: "被 ≥2 个顶层业务分组写入的表", tone: projected.summary.shared_write_count > 0 ? "warn" : "default" },
        { label: "隐式表", value: projected.summary.implicit_count, hint: "代码有读写但无 DDL/ORM 定义" },
        { label: "单域持有表", value: projected.summary.single_owner_count },
        { label: "只读表", value: projected.summary.read_only_count },
        { label: "外键关系", value: projected.summary.foreign_key_count, hint: "外键（子表 → 父表），仅统计两端都在切片内的真实外键" },
        { label: "读写方（合并同函数）", value: partyCardCount, hint: erd ? "ERD 模式不输出读写方卡片" : "同一函数既读又写只算一张卡" },
        { label: "上游 core 总量（限量前）", value: raw?.summary.total_tables ?? 0, hint: projected.truncated ? `上游表预算上限 ${recipe.dataLimit} 已截断` : "上游未截断", tone: projected.truncated ? "warn" : "default" },
        { label: "当前焦点表", value: focusTable?.label ?? projected.focus_table ?? "未指定", hint: erd ? `${projected.erd_hops} 跳局部外键邻域` : "点击左栏目录或表卡聚焦" },
        { label: "图活跃节点", value: dataActiveNodeCount(projected) },
      ]}
    >
      {projected.truncated && (
        <div className="metrics-note">
          上游投影按表预算截断（当前已展示 {projected.tables.length} 张切片表）；可通过搜索或风险筛选缩小范围。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;

  const primaryAction = focusTable ? (
    <button
      type="button"
      className="view-action"
      title={`以 ${focusTable.label} 为震源运行影响面查询`}
      onClick={() => onImpact?.(focusTable.id)}
    >影响面</button>
  ) : undefined;

  const hints = projected && !empty ? projected.hints : [];
  const banner = hints.length > 0 ? (
    <div className="view-banner warning" role="status">
      {hints.map((hint, index) => <span key={`${index}-${hint}`}>！{hint}</span>)}
    </div>
  ) : undefined;

  if (query.error) {
    return (
      <ViewShell className="data-model-view" ariaLabel="数据模型" contextPath={contextPath}>
        <div className="view-message error">数据模型查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!projected || query.loading) {
    return (
      <ViewShell className="data-model-view" ariaLabel="数据模型" contextPath={contextPath}>
        <div className="view-message"><span className="spinner" />正在投影数据模型…</div>
      </ViewShell>
    );
  }

  return (
    <ViewShell
      className="data-model-view"
      ariaLabel="数据模型"
      {...(contextPath ? { contextPath } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="data-model-canvas">
        {gate === "block" ? (
          <div className="view-message error">{assessment?.message}</div>
        ) : gate === "confirm" ? (
          <BudgetConfirm message={assessment?.message ?? ""} onForce={() => setForcedData(projected)} />
        ) : empty ? (
          <DataEmptyPanel state={empty} recipe={recipe} onRecipe={onRecipe} />
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局{erd ? "局部外键关系图" : "读写所有权图"}…</div>
        ) : layout.error ? (
          <div className="view-message error">ELK 布局失败：{layout.error}</div>
        ) : (
          <GraphStage<GraphNode, DataFlowEdge>
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            interaction={interaction}
            onPaneClick={() => {
              if (recipe.dataMode !== "erd" && recipe.dataFocusTable) {
                onRecipe({ ...recipe, dataFocusTable: null });
              }
            }}
            onReset={resetLayoutAndFit}
            onNodeClick={(node) => {
              const payload = node.data as {
                table?: DataTableNode;
                party?: DataPartyNode;
              };
              if (payload.table) {
                onRecipe({
                  ...recipe,
                  dataFocusTable: payload.table.id,
                  ...(recipe.dataMode === "erd" ? { dataErdHops: recipe.dataErdHops === 2 ? 2 : 1 } : {}),
                });
                onNode(inspectorFromTable(payload.table));
                return;
              }
              if (payload.party) {
                onNode(inspectorFromDataParty(projected, payload.party));
              }
            }}
            onEdgeClick={(edge) => {
              const model = edge.data as (DataModelEdge & RoutedEdgeData) | undefined;
              if (model) onEdge(dataEdgeTitle(model), [pathEdgeFromDataEdge(model)]);
            }}
            legendTitle="数据模型图例"
            legendItems={DATA_MODEL_LEGEND_ITEMS}
            layoutDirection={{ direction, onToggle: toggleDirection }}
            fitIdentity={fitIdentity}
            fitRequest={fitRequest}
            fitPadding={0.08}
            miniMap={baseNodes.length > 6}
            miniMapLabel="数据模型缩略图"
            minZoom={0.04}
            maxZoom={1.8}
          >
            <FocusTableViewport
              tableId={focusTableId}
              {...(focusPosition ? { posX: focusPosition.x, posY: focusPosition.y } : {})}
            />
          </GraphStage>
        )}
      </div>
    </ViewShell>
  );
}
