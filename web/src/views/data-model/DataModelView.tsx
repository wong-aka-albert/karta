/**
 * 数据模型 v2 主画布：L1 数据全景（唯一形态：纯表关系骨架图）↔ L3 固定 1 跳单表解剖图。
 *
 * - 全视图零模式切换器：不设多余视图、图层或跳数开关；点击表目录或双击 L1 表卡进入 L3；
 * - L1 只放表与显式 FK/JOIN 实线；0 显式关系仓库自动以业务协同虚线兜底（受只看精确连线约束）；
 * - L3 左列按业务域分组读写方（同函数读写合并），中列焦点表完整列，右列直接关联与协同卡片；
 * - 画布头左槽纯面包屑、右槽仅公共 `<MetricsPopover>`；
 * - 真实列绑定 FK/JOIN 走平台 `<RowPortHandles />` 行级端口，其余节点走 `<DirectedHandles />` 降级。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Edge, Node, NodeProps } from "@xyflow/react";
import { dataModelParams } from "../../state/params";
import type {
  DataClient,
  DataModelEdge,
  DataModelView as DataModelProjection,
  DataTableNode,
  PathEdge,
} from "../../api/types";
import { Button } from "../../components/base/Button";
import { BudgetConfirm } from "../../components/base/BudgetConfirm";
import { dataModelFitIdentity } from "../../components/base/dataModelFit";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { DATA_MODEL_LEGEND_ITEMS } from "../../components/base/legendItems";
import { DirectedHandles, GraphStage, RowPortHandles, type RowPortHandle } from "../../components/shell/GraphStage";
import { MetricsPopover, ViewContextPath, ViewShell, type MetricItem } from "../../components/shell/ViewShell";
import { useData } from "../../hooks/useData";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import {
  L1_TABLE_HEIGHT,
  L1_TABLE_WIDTH,
  L3_COOP_HEIGHT,
  L3_COOP_WIDTH,
  L3_DOMAIN_PAD_BOTTOM,
  L3_DOMAIN_PAD_TOP,
  L3_DOMAIN_PAD_X,
  L3_PARTY_HEIGHT,
  L3_PARTY_WIDTH,
  L3_ROW_HEIGHT,
  L3_TABLE_BOTTOM,
  L3_TABLE_HEADER,
  L3_TABLE_WIDTH,
  buildL3LayoutPlan,
  l3LayoutOptions,
  overviewLayoutOptions,
  overviewRelationEntries,
  overviewRelationsLayoutGraph,
  type L3CoopMeta,
  type L3LayoutPlan,
  type L3Link,
  type L3TablePresentation,
  type L3ReadWriteMeta,
  type RowPortHandleSpec,
} from "../../layout/dataModelGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import type { ViewRecipe } from "../../state/recipe";
import { budgetGate } from "../../shared/budgetShared";
import {
  columnCount,
  dataBudgetAssessment,
  dataContainerKey,
  dataEdgeLabel,
  dataEdgeTitle,
  dataEdgeVisual,
  dataEmptyState,
  dataPartyKey,
  dataSliceFilters,
  dataTableSecondaryRisks,
  findDataTable,
  inspectorFromDataParty,
  inspectorFromTable,
  isCoopRelation,
  mergedTableParties,
  ownershipStatusLabel,
  pathEdgeFromDataEdge,
  relatedDataSlice,
  sliceDataModelView,
  tableRelationEdges,
  type DataEmptyState,
  type DataModelSliceFilters,
  type MergedTableParty,
} from "../../shared/dataModelShared";
import { fileName, kindIcon, nodeKindLabel, type InspectorNode } from "../../shared/ui";
import {
  backToDataOverview,
  resetDataModelFilters,
} from "./dataModelSlice";

type GraphNode = Node<Record<string, unknown>>;

interface OverviewTableData {
  table: DataTableNode;
}

interface DomainData {
  label: string;
  path: string;
  warning: boolean;
  partyCount: number;
}

interface PartyData {
  entry: MergedTableParty;
  onOpenFlow(partyId: string): void;
}

interface L3TableData {
  presentation: L3TablePresentation;
  ports: RowPortHandleSpec[];
  focused: boolean;
  onFocusTable(tableId: string): void;
}

interface CoopCardData {
  meta: L3CoopMeta;
  onEvidence(evidence: { function: string; label?: string; file?: string; line: number }): void;
}

interface RenderedEdgeData extends RoutedEdgeData {
  edge?: DataModelEdge;
  readWrite?: L3ReadWriteMeta;
  coop?: L3CoopMeta;
}

type DataFlowEdge = Edge<RenderedEdgeData>;

const nodeTypes = {
  dataOverviewTable: OverviewTableCard,
  dataDomain: DomainCard,
  dataParty: L3PartyCard,
  dataL3Table: L3TableCard,
  dataCoop: CoopCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

/* ------------------------------- 节点组件 -------------------------------- */

function OverviewTableCard({ data, selected }: NodeProps<Node<OverviewTableData & Record<string, unknown>, "dataOverviewTable">>) {
  const table = data.table;
  const risks = dataTableSecondaryRisks(table);
  return (
    <div
      className={`data-overview-table-card status-${table.ownership_status} ${selected ? "selected" : ""} ${table.is_shared_write ? "is-shared-write" : ""} ${table.is_implicit ? "is-implicit" : ""}`}
      style={{ width: L1_TABLE_WIDTH, height: L1_TABLE_HEIGHT }}
      title={`${table.label} · 单击锁高亮，双击进入单表解剖图`}
    >
      <DirectedHandles />
      <div className="data-overview-table-head">
        <code>{table.label}</code>
        <span className={`data-ownership status-${table.ownership_status}`}>{ownershipStatusLabel(table.ownership_status)}</span>
      </div>
      <div className="data-overview-table-meta tabular">
        <span>读 {table.read_count} / 写 {table.write_count}</span>
        <span>FK {table.foreign_key_out_count + table.foreign_key_in_count}</span>
      </div>
      {risks.length > 0 && (
        <div className="data-risks">
          {risks.map((risk) => (
            <span key={risk.kind} className={`data-badge risk-${risk.kind}`} title={risk.title}>{risk.label}</span>
          ))}
        </div>
      )}
    </div>
  );
}

function DomainCard({ data }: NodeProps<Node<DomainData & Record<string, unknown>, "dataDomain">>) {
  return (
    <div className={`data-domain-group ${data.warning ? "is-warning" : ""}`} title={data.path}>
      <div className="data-domain-head">
        <strong>{data.label}</strong>
        <span>{data.partyCount} 读写方</span>
      </div>
    </div>
  );
}

function L3PartyCard({ data, selected }: NodeProps<Node<PartyData & Record<string, unknown>, "dataParty">>) {
  const entry = data.entry;
  const party = entry.party;
  const readerFile = entry.reader ? fileName(entry.reader.site.file) : "";
  const writerFile = entry.writer ? fileName(entry.writer.site.file) : "";
  const sameFile = Boolean(readerFile && writerFile && readerFile === writerFile);
  const siteText = entry.sides.map((side) => {
    const item = side === "reader" ? entry.reader : entry.writer;
    if (!item) return "";
    const role = side === "reader" ? "读" : "写";
    const name = fileName(item.site.file);
    return side === "writer" && sameFile
      ? `${role} :${item.site.line}`
      : `${role} ${name}:${item.site.line}`;
  }).filter(Boolean).join(" · ");
  const siteTitle = entry.sides.map((side) => {
    const item = side === "reader" ? entry.reader : entry.writer;
    return item ? `${side === "reader" ? "读" : "写"} ${item.site.file}:${item.site.line}` : "";
  }).filter(Boolean).join(" · ");
  return (
    <div
      className={`data-l3-party ${entry.writer ? "side-writer" : "side-reader"} ${selected ? "selected" : ""}`}
      style={{ width: L3_PARTY_WIDTH, height: L3_PARTY_HEIGHT }}
    >
      <DirectedHandles />
      <div className="card-kicker">
        {entry.writer && <span className="data-party-role side-writer">写</span>}
        {entry.reader && <span className="data-party-role side-reader">读</span>}
        <span>{kindIcon(party.kind)} {nodeKindLabel(party.kind)}</span>
      </div>
      <div className="symbol-title"><strong title={party.label}>{party.label}</strong></div>
      <div className="card-path" title={siteTitle}>{siteText}</div>
      <button
        type="button"
        className="data-party-flow nodrag"
        title={`在统一业务流程中执行 ${party.label}`}
        onClick={(event) => {
          event.stopPropagation();
          data.onOpenFlow(party.id);
        }}
      >查看执行流 →</button>
    </div>
  );
}

function L3TableCard({ data, selected }: NodeProps<Node<L3TableData & Record<string, unknown>, "dataL3Table">>) {
  const { presentation, focused } = data;
  const table = presentation.table;
  const risks = dataTableSecondaryRisks(table);
  return (
    <div
      className={`data-l3-card ${focused ? "is-focus-table" : "is-related-table"} status-${table.ownership_status} ${table.is_shared_write ? "is-shared-write" : ""} ${table.is_implicit ? "is-implicit" : ""} ${selected ? "selected" : ""}`}
      style={{ width: L3_TABLE_WIDTH, height: presentation.height }}
      data-table-card={table.id}
    >
      <DirectedHandles />
      <RowPortHandles ports={data.ports as RowPortHandle[]} />
      <header className="data-l3-card-head" style={{ height: L3_TABLE_HEADER }}>
        <div className="data-l3-card-title">
          <code title={table.id}>{table.label}</code>
          <span className={`data-ownership status-${table.ownership_status}`}>{ownershipStatusLabel(table.ownership_status)}</span>
          {focused && <span className="data-focus-chip">焦点</span>}
        </div>
        <div className="data-l3-card-sub">
          <span className="tabular">读 {table.read_count} / 写 {table.write_count}</span>
          <span>已知 {columnCount(table)} 列</span>
          {risks.slice(0, 1).map((risk) => (
            <span key={risk.kind} className={`data-badge risk-${risk.kind}`} title={risk.title}>{risk.label}</span>
          ))}
          {presentation.hiddenCount > 0 && <span className="data-l3-more">+{presentation.hiddenCount} 列</span>}
          {!focused && (
            <button
              type="button"
              className="data-focus-link nodrag"
              title={`切换到 ${table.label} 的单表解剖图`}
              onClick={(event) => {
                event.stopPropagation();
                data.onFocusTable(table.id);
              }}
            >聚焦 →</button>
          )}
        </div>
      </header>
      <div className="data-l3-rows">
        {table.is_implicit ? (
          <div className="data-l3-row muted" style={{ height: L3_ROW_HEIGHT }}>暂无表结构定义 · 仅检测到代码读写</div>
        ) : presentation.columns.length === 0 ? (
          <div className="data-l3-row muted" style={{ height: L3_ROW_HEIGHT }}>暂无列信息</div>
        ) : presentation.columns.map((column) => (
          <div
            key={column.name}
            className={`data-l3-row ${column.primary_key ? "is-pk" : ""} ${column.foreign_key ? "is-fk" : ""}`}
            style={{ height: L3_ROW_HEIGHT }}
            title={`${column.name}: ${column.ty}${column.primary_key ? " · PK" : ""}${column.foreign_key ? " · FK" : ""}`}
          >
            <code className="data-l3-col-name">{column.name}</code>
            <span className="data-l3-col-type">{column.ty}</span>
            {column.primary_key && <span className="data-l3-col-flag pk">PK</span>}
            {column.foreign_key && <span className="data-l3-col-flag fk">FK</span>}
          </div>
        ))}
      </div>
      <span className="data-l3-height-tail" style={{ height: L3_TABLE_BOTTOM }} aria-hidden="true" />
    </div>
  );
}

function CoopCard({ data }: NodeProps<Node<CoopCardData & Record<string, unknown>, "dataCoop">>) {
  const { meta } = data;
  const first = meta.evidence[0];
  const isTx = meta.edge.relation === "co_transaction";
  return (
    <div
      className={`data-coop-card ${isTx ? "is-transaction" : "is-access"}`}
      style={{ width: L3_COOP_WIDTH, height: L3_COOP_HEIGHT }}
      data-coop-neighbor={meta.neighborId}
      title={dataEdgeTitle(meta.edge)}
    >
      <DirectedHandles />
      <div className="data-coop-head">
        <span className="data-coop-kind">{isTx ? "同事务" : `协同 · ${meta.evidence.length} 函数`}</span>
        <code>{meta.neighborLabel}</code>
      </div>
      {first && (
        <button
          type="button"
          className="data-coop-evidence nodrag"
          title={`定位到 ${first.file ?? ""}:${first.line}`}
          onClick={(event) => {
            event.stopPropagation();
            data.onEvidence(first);
          }}
        >
          <span>{first.label || first.function}</span>
          <small className="tabular">{first.file ? `${fileName(first.file)}:${first.line}` : ""}</small>
        </button>
      )}
      {meta.evidence.length > 1 && <small className="data-coop-more">另有 {meta.evidence.length - 1} 个触发函数</small>}
    </div>
  );
}

/* ------------------------------- 空态面板 -------------------------------- */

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
          <Button
            variant="primary"
            onClick={() => onRecipe(state.kind === "focus_missing" ? backToDataOverview(recipe) : resetDataModelFilters(recipe))}
          >{state.kind === "focus_missing" ? "返回数据全景" : "重置筛选"}</Button>
        </div>
      )}
    </div>
  );
}

/* -------------------------------- 主视图 --------------------------------- */

export interface DataModelViewProps {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  onImpact?(targetId: string): void;
  onBusinessEmpty?(empty: boolean): void;
  onDataData?(view: DataModelProjection | null): void;
}

function mergeSupplement(base: DataModelProjection, extra: DataModelProjection): DataModelProjection {
  const tables = [...base.tables];
  for (const table of extra.tables) {
    const index = tables.findIndex((item) => item.id === table.id);
    if (index >= 0) tables[index] = table;
    else tables.push(table);
  }
  const parties = [...base.parties];
  for (const party of extra.parties) {
    if (!parties.some((item) => item.id === party.id && item.side === party.side)) parties.push(party);
  }
  const edges = [...base.edges];
  for (const edge of extra.edges) {
    if (!edges.some((item) => item.relation === edge.relation && item.src === edge.src && item.dst === edge.dst
      && item.file === edge.file && item.line === edge.line && item.source_column === edge.source_column && item.target_column === edge.target_column)) {
      edges.push(edge);
    }
  }
  return { ...base, tables, parties, edges };
}

export function DataModelView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onBusinessEmpty,
  onDataData,
}: DataModelViewProps) {
  const params = useMemo(() => dataModelParams(recipe), [
    recipe.dataHideTests,
    recipe.filters.extracted_only,
    recipe.dataScope,
    recipe.dataSharedWritesOnly,
    recipe.dataLimit,
  ]);
  const paramsKey = useMemo(() => JSON.stringify(params), [params]);
  const query = useData(() => client.dataModel(params), [client, paramsKey]);
  const raw = query.data;

  useEffect(() => { onDataData?.(raw); }, [raw, onDataData]);
  useEffect(() => () => onDataData?.(null), [onDataData]);

  const sliceFilters = useMemo<DataModelSliceFilters>(() => dataSliceFilters(recipe), [
    recipe.dataSearch,
    recipe.dataImplicitOnly,
    recipe.dataSharedWritesOnly,
  ]);
  const filteredView = useMemo(() => (raw ? sliceDataModelView(raw, sliceFilters) : null), [raw, sliceFilters]);
  const inTable = recipe.dataDisplay === "table";
  const needsSupplement = Boolean(raw?.truncated && inTable && recipe.dataFocusTable);
  const supplementKey = needsSupplement
    ? JSON.stringify({ ...params, focus_table: recipe.dataFocusTable, erd_hops: 1 })
    : "";
  const supplement = useData(
    () => (needsSupplement && recipe.dataFocusTable
      ? client.dataModel({ ...params, focus_table: recipe.dataFocusTable, erd_hops: 1 })
      : Promise.resolve(null)),
    [client, supplementKey],
  );
  const displayView = useMemo<DataModelProjection | null>(() => {
    if (!raw) return null;
    return needsSupplement && supplement.data ? mergeSupplement(raw, supplement.data) : raw;
  }, [raw, needsSupplement, supplement.data]);

  const coreEmpty = useMemo(() => (raw ? dataEmptyState(raw, recipe) : null), [raw, recipe]);
  const noSource = coreEmpty?.kind === "no_source";
  useEffect(() => { onBusinessEmpty?.(noSource); }, [noSource, onBusinessEmpty]);

  const focus = useMemo(
    () => (inTable && displayView ? findDataTable(displayView.tables, recipe.dataFocusTable) : null),
    [inTable, displayView, recipe.dataFocusTable],
  );
  const focusId = focus?.id ?? null;

  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const [fitRequest, setFitRequest] = useState(0);
  const [forcedData, setForcedData] = useState<DataModelProjection | null>(null);
  const assessment = useMemo(
    () => (filteredView && recipe.dataDisplay === "overview" ? dataBudgetAssessment(filteredView) : null),
    [filteredView, recipe.dataDisplay],
  );
  const gate = budgetGate(assessment, forcedData !== null && forcedData === filteredView);
  const budgetHolds = gate !== "render";

  // 「只看精确连线」开启时不展示推断业务协同边（L1 兜底与 L3 下区同样受约束）。
  const relationsSource = useMemo<DataModelProjection | null>(() => {
    if (!displayView) return null;
    if (!recipe.filters.extracted_only) return displayView;
    return { ...displayView, edges: displayView.edges.filter((edge) => !isCoopRelation(edge)) };
  }, [displayView, recipe.filters.extracted_only]);

  const l3Plan = useMemo<L3LayoutPlan | null>(() => {
    if (!inTable || !relationsSource || !focus) return null;
    const slice = relatedDataSlice(relationsSource, focus.id, 1);
    return buildL3LayoutPlan(relationsSource, slice, direction);
  }, [inTable, relationsSource, focus, direction]);

  const overviewGraph = useMemo(() => {
    if (inTable || !filteredView || filteredView.tables.length === 0) return null;
    return overviewRelationsLayoutGraph(filteredView, direction, recipe.filters.extracted_only);
  }, [inTable, filteredView, direction, recipe.filters.extracted_only]);

  const layoutGraph = inTable ? (l3Plan?.graph ?? null) : overviewGraph;
  const layoutOptions = useMemo(
    () => (inTable ? l3LayoutOptions(direction) : overviewLayoutOptions(direction)),
    [inTable, direction],
  );
  const layout = useElkLayout(budgetHolds ? null : layoutGraph, layoutOptions);

  const focusTable = useCallback((tableId: string) => {
    if (recipe.dataDisplay === "table" && recipe.dataFocusTable === tableId) return;
    onRecipe({ ...recipe, dataDisplay: "table", dataFocusTable: tableId });
  }, [onRecipe, recipe]);

  /** 单表读写方条目直达统一 Flow L3：以该函数/方法为入口现场展开执行流。 */
  const openPartyFlow = useCallback((partyId: string) => {
    onRecipe({
      ...recipe,
      view: "flow",
      flowLevel: "entry",
      flowGroup: null,
      flowTopic: null,
      focus: partyId,
      flowSignal: null,
    });
  }, [onRecipe, recipe]);

  const onEvidence = useCallback((evidence: { function: string; label?: string; file?: string; line: number }) => {
    onNode({
      id: evidence.function,
      label: evidence.label || evidence.function,
      kind: "function",
      file: evidence.file ?? "",
      line: evidence.line,
      end_line: evidence.line,
    });
  }, [onNode]);

  const baseNodes = useMemo<GraphNode[]>(() => {
    if (budgetHolds) return [];
    if (!inTable) {
      if (!filteredView || !overviewGraph) return [];
      const nodes: GraphNode[] = [];
      for (const table of filteredView.tables) {
        const position = layout.positions[table.id];
        if (!position) continue;
        nodes.push({
          id: table.id,
          type: "dataOverviewTable",
          position: { x: position.x, y: position.y },
          width: position.width || L1_TABLE_WIDTH,
          height: position.height || L1_TABLE_HEIGHT,
          data: { table },
        });
      }
      return nodes;
    }
    if (!l3Plan || !displayView || !focus) return [];
    const nodes: GraphNode[] = [];
    const entries = mergedTableParties(displayView, focus);
    const entryByNode = new Map(entries.map((entry) => [dataPartyKey(entry.party), entry]));
    const containers = new Map(displayView.containers.map((container) => [container.id, container]));
    // ELK 以扁平分区排出左列读写方；这里按业务域成员的包围盒合成 React Flow 父容器。
    const domainOrigins = new Map<string, { x: number; y: number }>();
    for (const domain of l3Plan.domains) {
      const members = domain.partyIds
        .map((partyId) => layout.positions[partyId])
        .filter((position): position is NonNullable<typeof position> => Boolean(position));
      if (members.length === 0) continue;
      const firstEntry = entries.find((entry) => dataContainerKey(entry.containerId) === domain.id);
      if (!firstEntry) continue;
      const minX = Math.min(...members.map((member) => member.x));
      const minY = Math.min(...members.map((member) => member.y));
      const maxX = Math.max(...members.map((member) => member.x + (member.width || L3_PARTY_WIDTH)));
      const maxY = Math.max(...members.map((member) => member.y + (member.height || L3_PARTY_HEIGHT)));
      const x = minX - L3_DOMAIN_PAD_X;
      const y = minY - L3_DOMAIN_PAD_TOP;
      const width = maxX - minX + L3_DOMAIN_PAD_X * 2;
      const height = maxY - minY + L3_DOMAIN_PAD_TOP + L3_DOMAIN_PAD_BOTTOM;
      domainOrigins.set(domain.id, { x, y });
      const container = containers.get(domain.containerId);
      const label = container?.label ?? firstEntry.group.split("/").filter(Boolean).pop() ?? firstEntry.group;
      const warning = focus.is_shared_write && focus.writer_groups.includes(firstEntry.group);
      nodes.push({
        id: domain.id,
        type: "dataDomain",
        position: { x, y },
        width,
        height,
        zIndex: 0,
        selectable: false,
        data: { label, path: container?.path ?? firstEntry.group, warning, partyCount: domain.partyIds.length } satisfies DomainData,
      });
    }
    for (const entry of entries) {
      const id = dataPartyKey(entry.party);
      const absolute = layout.positions[id];
      const parentId = dataContainerKey(entry.containerId);
      const origin = domainOrigins.get(parentId);
      if (!absolute || !origin) continue;
      nodes.push({
        id,
        type: "dataParty",
        position: { x: absolute.x - origin.x, y: absolute.y - origin.y },
        width: absolute.width || L3_PARTY_WIDTH,
        height: absolute.height || L3_PARTY_HEIGHT,
        parentId,
        extent: "parent",
        zIndex: 2,
        data: { entry: entryByNode.get(id) ?? entry, onOpenFlow: openPartyFlow } satisfies PartyData,
      });
    }
    const tableIds = [focus.id, ...l3Plan.slice.related.map((item) => item.table.id)];
    for (const tableId of tableIds) {
      const position = layout.positions[tableId];
      const presentation = l3Plan.presentations.get(tableId);
      if (!position || !presentation) continue;
      nodes.push({
        id: tableId,
        type: "dataL3Table",
        position: { x: position.x, y: position.y },
        width: position.width || L3_TABLE_WIDTH,
        height: position.height || presentation.height,
        zIndex: tableId === focus.id ? 3 : 1,
        data: {
          presentation,
          ports: l3Plan.portsByTable.get(tableId) ?? [],
          focused: tableId === focus.id,
          onFocusTable: focusTable,
        } satisfies L3TableData,
      });
    }
    for (const [id, meta] of l3Plan.coopCards) {
      const position = layout.positions[id];
      if (!position) continue;
      nodes.push({
        id,
        type: "dataCoop",
        position: { x: position.x, y: position.y },
        width: position.width || L3_COOP_WIDTH,
        height: position.height || L3_COOP_HEIGHT,
        zIndex: 1,
        data: { meta, onEvidence } satisfies CoopCardData,
      });
    }
    return nodes;
  }, [budgetHolds, displayView, filteredView, focus, focusTable, inTable, l3Plan, layout.positions, onEvidence, openPartyFlow, overviewGraph]);

  const baseEdges = useMemo<DataFlowEdge[]>(() => {
    if (budgetHolds) return [];
    const placedNodes = new Set(baseNodes.map((node) => node.id));
    if (!inTable) {
      if (!filteredView) return [];
      const result: DataFlowEdge[] = [];
      for (const { edge, id } of overviewRelationEntries(filteredView, recipe.filters.extracted_only)) {
        if (!placedNodes.has(edge.src) || !placedNodes.has(edge.dst)) continue;
        const route = layout.edges[id];
        const visual = dataEdgeVisual(edge);
        result.push({
          id,
          type: "elk",
          source: edge.src,
          target: edge.dst,
          data: {
            ...edge,
            ...(route ? { route } : {}),
            arrow: visual.arrow,
            labelClass: `edge-${edge.relation}`,
          },
          label: dataEdgeLabel(edge),
          className: `data-edge data-edge-${edge.relation}`,
          style: {
            stroke: visual.stroke,
            strokeWidth: visual.strokeWidth,
            opacity: visual.opacity,
            ...(visual.strokeDasharray ? { strokeDasharray: visual.strokeDasharray } : {}),
          },
        });
      }
      return result;
    }
    if (!l3Plan) return [];
    const result: DataFlowEdge[] = [];
    for (const link of l3Plan.links as L3Link[]) {
      if (!placedNodes.has(link.source) || !placedNodes.has(link.target)) continue;
      const route = layout.edges[link.id];
      if (link.readWrite) {
        const rw = link.readWrite;
        const hasWriter = rw.sides.includes("writer");
        const visual = dataEdgeVisual({ relation: hasWriter ? "writes_table" : "reads_table", confidence: rw.edge.confidence });
        result.push({
          id: link.id,
          type: "elk",
          source: link.source,
          target: link.target,
          data: {
            ...rw.edge,
            ...(route ? { route } : {}),
            readWrite: rw,
            arrow: visual.arrow,
            labelClass: `edge-${hasWriter ? "writes_table" : "reads_table"}`,
          },
          label: rw.label,
          className: `data-edge data-edge-${hasWriter ? "writes_table" : "reads_table"}`,
          style: {
            stroke: visual.stroke,
            strokeWidth: hasWriter ? Math.max(2.1, visual.strokeWidth) : visual.strokeWidth,
            opacity: visual.opacity,
            ...(hasWriter ? {} : visual.strokeDasharray ? { strokeDasharray: visual.strokeDasharray } : {}),
          },
        });
        continue;
      }
      if (link.coop && link.edge) {
        const visual = dataEdgeVisual(link.edge);
        result.push({
          id: link.id,
          type: "elk",
          source: link.source,
          target: link.target,
          data: {
            ...link.edge,
            ...(route ? { route } : {}),
            edge: link.edge,
            coop: link.coop,
            arrow: visual.arrow,
            labelClass: `edge-${link.edge.relation}`,
          },
          label: link.label,
          className: `data-edge data-edge-${link.edge.relation}`,
          style: {
            stroke: visual.stroke,
            strokeWidth: visual.strokeWidth,
            opacity: visual.opacity,
            ...(visual.strokeDasharray ? { strokeDasharray: visual.strokeDasharray } : {}),
          },
        });
        continue;
      }
      if (link.edge) {
        const visual = dataEdgeVisual(link.edge);
        result.push({
          id: link.id,
          type: "elk",
          source: link.source,
          target: link.target,
          ...(link.sourceHandle ? { sourceHandle: link.sourceHandle } : {}),
          ...(link.targetHandle ? { targetHandle: link.targetHandle } : {}),
          data: {
            ...link.edge,
            ...(route ? { route } : {}),
            edge: link.edge,
            arrow: visual.arrow,
            labelClass: `edge-${link.edge.relation}`,
          },
          label: link.label,
          className: `data-edge data-edge-${link.edge.relation}`,
          style: {
            stroke: visual.stroke,
            strokeWidth: visual.strokeWidth,
            opacity: visual.opacity,
            ...(visual.strokeDasharray ? { strokeDasharray: visual.strokeDasharray } : {}),
          },
        });
      }
    }
    return result;
  }, [baseNodes, budgetHolds, filteredView, inTable, l3Plan, layout.edges, recipe.filters.extracted_only]);

  const interaction = useInteractiveGraph<GraphNode, DataFlowEdge>(baseNodes, baseEdges, null, { softNodeFocus: true });
  // 切换焦点表/返回全景时清除上一张表的画布选中，避免旧节点描边与右栏旧证据残留。
  const lastFocusRef = useRef<string | null | undefined>(undefined);
  const clearSelection = interaction.clearSelection;
  useEffect(() => {
    if (lastFocusRef.current === focusId) return;
    lastFocusRef.current = focusId;
    clearSelection();
  }, [focusId, clearSelection]);
  const resetLayout = interaction.resetLayout;
  const resetLayoutAndFit = useCallback(() => {
    resetLayout();
    setFitRequest((previous) => previous + 1);
  }, [resetLayout]);

  const fitIdentity = useMemo(() => (
    layoutGraph && baseNodes.length > 0
      ? dataModelFitIdentity({
        mode: recipe.dataDisplay,
        focusTable: focusId,
        hops: 1,
        nodes: baseNodes,
        direction,
      })
      : null
  ), [layoutGraph, baseNodes, recipe.dataDisplay, focusId, direction]);

  /* ------------------------------ 头部与控制 ----------------------------- */
  const projectedForHeader = inTable ? displayView : filteredView;
  const focusRelations = inTable && focus && relationsSource ? tableRelationEdges(relationsSource, focus) : null;
  const overviewMetrics: MetricItem[] = filteredView ? (() => {
    const summary = filteredView.summary;
    const tx = summary.co_transaction_count ?? 0;
    const access = summary.co_access_count ?? 0;
    return [
      { label: "总表数", value: summary.total_tables },
      { label: "单域持有", value: summary.single_owner_count, tone: "good" },
      { label: "多域共写", value: summary.shared_write_count, tone: summary.shared_write_count > 0 ? "risk" : "muted" },
      { label: "隐式表", value: summary.implicit_count, tone: summary.implicit_count > 0 ? "warn" : "muted" },
      { label: "显式外键 FK", value: summary.foreign_key_count ?? 0, hint: "Schema 外键实线" },
      { label: "SQL JOIN", value: summary.sql_join_count ?? 0, hint: "源码 JOIN ON 列级实线" },
      {
        label: "业务协同",
        value: recipe.filters.extracted_only ? 0 : tx + access,
        hint: recipe.filters.extracted_only ? "只看精确连线已隐藏推断协同" : `同事务 ${tx} · 同函数共读 ${access}`,
      },
    ];
  })() : [];
  const focusMetrics: MetricItem[] = focus && focusRelations ? (() => {
    const tx = focusRelations.coop.filter((item) => item.edge.relation === "co_transaction").length;
    const access = focusRelations.coop.filter((item) => item.edge.relation === "co_access").length;
    return [
      {
        label: "所有权状态",
        value: ownershipStatusLabel(focus.ownership_status),
        tone: focus.is_shared_write ? "risk" : focus.is_implicit ? "warn" : "good",
      },
      { label: "读调用", value: focus.read_count },
      { label: "写调用", value: focus.write_count },
      { label: "写入域", value: focus.writer_groups.length },
      { label: "已知列", value: columnCount(focus) },
      { label: "外键 ↑引用", value: focus.foreign_key_out_count, hint: "本表 → 父表" },
      { label: "外键 ↓被引用", value: focus.foreign_key_in_count, hint: "子表 → 本表" },
      { label: "业务协同", value: focusRelations.coop.length, hint: `同事务 ${tx} · 同函数 ${access}` },
    ];
  })() : [];

  const summaryPopover = projectedForHeader && !noSource ? (
    inTable && focus ? (
      <MetricsPopover
        title="单表解剖图指标"
        summary={`读 ${focus.read_count} · 写 ${focus.write_count}`}
        metrics={focusMetrics}
      />
    ) : filteredView ? (
      <MetricsPopover
        title="数据全景指标"
        summary={`${filteredView.summary.total_tables} 表 · ${filteredView.summary.shared_write_count} 共写`}
        metrics={overviewMetrics}
      />
    ) : undefined
  ) : undefined;

  // 画布头路径不依赖投影是否已返回：加载、报错和空态也保持“数据全景”，避免先闪全局。
  const contextPath = (
    <ViewContextPath
      items={inTable && focus
        ? [
          {
            label: "数据全景",
            title: "返回 L1 数据全景",
            onClick: () => onRecipe(backToDataOverview(recipe)),
          },
          { label: focus.label, title: focus.id, current: true },
        ]
        : [{ label: "数据全景", title: "L1 数据全景", current: true }]}
    />
  );

  const hints = filteredView && !coreEmpty ? filteredView.hints : [];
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
  if (!raw || query.loading) {
    return (
      <ViewShell className="data-model-view" ariaLabel="数据模型" contextPath={contextPath}>
        <div className="view-message"><span className="spinner" />正在投影数据模型…</div>
      </ViewShell>
    );
  }
  if (coreEmpty) {
    return (
      <ViewShell className="data-model-view" ariaLabel="数据模型" contextPath={contextPath}>
        <div className="data-model-canvas"><DataEmptyPanel state={coreEmpty} recipe={recipe} onRecipe={onRecipe} /></div>
      </ViewShell>
    );
  }

  const filteredEmpty = !inTable && filteredView !== null && filteredView.tables.length === 0;
  const missingFocus = inTable && focus === null;
  const legendItems = DATA_MODEL_LEGEND_ITEMS;

  return (
    <ViewShell
      className="data-model-view"
      ariaLabel="数据模型"
      contextPath={contextPath}
      {...(summaryPopover ? { summaryPill: summaryPopover } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="data-model-canvas" data-data-display={recipe.dataDisplay}>
        {gate === "block" ? (
          <div className="view-message error">{assessment?.message}</div>
        ) : gate === "confirm" ? (
          <BudgetConfirm message={assessment?.message ?? ""} onForce={() => setForcedData(filteredView)} />
        ) : filteredEmpty && filteredView ? (
          <DataEmptyPanel
            state={{
              kind: "filtered",
              title: "当前筛选条件下没有匹配的数据表",
              detail: "搜索与风险芯片同时作用于左栏目录与 L1 数据全景；清空搜索或取消风险芯片即可恢复。",
              hints: [],
              sources: [],
            }}
            recipe={recipe}
            onRecipe={onRecipe}
          />
        ) : missingFocus ? (
          <DataEmptyPanel
            state={{
              kind: "focus_missing",
              title: "当前焦点表不在投影里",
              detail: "可能被截断或已从仓库移除；返回数据全景重新选择表。",
              hints: [],
              sources: [],
            }}
            recipe={recipe}
            onRecipe={onRecipe}
          />
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局{inTable ? "单表解剖图" : "数据全景"}…</div>
        ) : layout.error ? (
          <div className="view-message error">ELK 布局失败：{layout.error}</div>
        ) : (
          <GraphStage<GraphNode, DataFlowEdge>
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={nodeTypes as unknown as import("@xyflow/react").NodeTypes}
            edgeTypes={edgeTypes}
            interaction={interaction}
            onReset={resetLayoutAndFit}
            onNodeClick={(node) => {
              const payload = node.data as Partial<L3TableData & PartyData & OverviewTableData & CoopCardData>;
              if (payload.presentation) {
                onNode(inspectorFromTable(payload.presentation.table));
                return;
              }
              if (payload.table) {
                onNode(inspectorFromTable(payload.table));
                return;
              }
              if (payload.entry) {
                const entry = payload.entry;
                const primary = entry.writer ?? entry.reader;
                if (primary) onNode(inspectorFromDataParty(displayView ?? filteredView!, primary.party));
                return;
              }
              if (payload.meta?.evidence?.[0]) onEvidence(payload.meta.evidence[0]);
            }}
            onNodeDoubleClick={(node) => {
              const payload = node.data as Partial<L3TableData & OverviewTableData>;
              if (payload.table) {
                focusTable(payload.table.id);
                return;
              }
              if (payload.presentation && !payload.focused) focusTable(payload.presentation.table.id);
            }}
            onEdgeClick={(edge) => {
              const model = edge.data as RenderedEdgeData | undefined;
              if (!model) return;
              if (model.readWrite) {
                const rw = model.readWrite;
                const title = `${rw.label} · ${rw.partyLabel} → ${inTable && focus ? focus.label : ""}`;
                onEdge(title, [pathEdgeFromDataEdge(rw.edge)]);
                return;
              }
              if (model.coop) {
                const evidence = model.coop.evidence[0];
                if (evidence) onEvidence(evidence);
                else if (model.coop.edge) onEdge(dataEdgeTitle(model.coop.edge), [pathEdgeFromDataEdge(model.coop.edge)]);
                return;
              }
              const actual = model.edge ?? (model as unknown as DataModelEdge);
              if (actual?.relation) onEdge(dataEdgeTitle(actual), [pathEdgeFromDataEdge(actual)]);
            }}
            legendTitle="数据模型图例"
            legendItems={legendItems}
            layoutDirection={{ direction, onToggle: toggleDirection }}
            fitIdentity={fitIdentity}
            fitRequest={fitRequest}
            fitPadding={0.1}
            miniMap={inTable ? baseNodes.length > 12 : baseNodes.length > 6}
            miniMapLabel="数据模型缩略图"
            minZoom={0.06}
            maxZoom={1.8}
          />
        )}
      </div>
    </ViewShell>
  );
}
