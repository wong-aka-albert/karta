/**
 * 视图 9：数据模型与表读写所有权图（Phase 2B Step7）。
 *
 * 本文件包含:
 * - [`DataModelView`] —双模式视图：所有权（业务模块复合容器 + 真实读写函数/文件卡 ↔ 数据表卡）
 *   与局部聚合 ERD（焦点表 1–2 跳外键切片）；工具栏见 `DataModelToolbar.tsx`;
 * - [`TableCard`]/[`PartyCard`]/[`ContainerCard`]/[`TableColumnCard`] —表、读写参与方、
 *   业务模块容器与「数据表列」容器卡片;
 * - [`DataEmptyPanel`] —诚实空态（本仓没有数据库模型）与「被筛选排除」「焦点缺失」三种口径。
 *
 * 硬约束:
 * - ELK 只在 Worker 中运行；布局输入由 [`dataModelLayoutGraph`] 纯函数给出，
 *   `useElkLayout` 在输入身份不匹配时返回空坐标，本视图再要求「父容器坐标存在」才挂子节点，
 *   因此竞态下不会把新表/参与方挂到上一轮旧容器里;
 * - 复合容器保留 `sections` 转绝对坐标的既有链路，`elevateNodesOnSelect={false}`;
 * - 初始视口不用 ReactFlow 的 `fitView` prop（它在节点量完尺寸前就结算，会按半布局
 *   边界把 zoom 夹到 1 而裁掉右侧表卡），改由 [`LayoutFitController`] 在测量
 *   完成后按当前布局身份适配一次;hover/选中/Inspector/Overlay/拖拽/面板尺寸变化
 *   都不改布局身份，因此不会重置用户的缩放与平移;
 * - 不引入 `markerEnd`：线身与箭头统一交给 `ElkOrthogonalEdge` + `arrowGeometry`，
 *   加粗的写边也会把线身收在箭头根部，不会遮住箭头;
 * - 请求始终是真实 `GET /api/view/data`（或 WASM `data_model`）：空态不渲染空画布假装成功。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Background,
  Handle,
  Position,
  ReactFlow,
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
  ViewKind,
} from "../../api/types";
import { Button } from "../../components/base/Button";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { kindIcon, shortPath, type InspectorNode } from "../../shared/ui";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { DATA_MODEL_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextChip,
  ViewShell,
} from "../../components/shell/ViewShell";
import { useData } from "../../hooks/useData";
import { useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import {
  DATA_MODEL_LAYOUT_OPTIONS,
  DATA_TABLE_SIZE,
  DATA_TABLE_SIZE_ERD,
  dataModelLayoutGraph,
} from "../../layout/dataModelGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import type { ViewRecipe } from "../../state/recipe";
import {
  DATA_DEFAULTS,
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
import { LayoutFitController, DATA_MODEL_FIT_OPTIONS, dataModelFitIdentity } from "../../components/base/dataModelFit";
import { BudgetConfirm } from "../../components/base/BudgetConfirm";
import { budgetGate } from "../../shared/budgetShared";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";

type ContainerNode = Node<{ container: DataContainer } & Record<string, unknown>, "dataContainer">;
type TableColumnNode = Node<
  { tableCount: number; foreignKeyCount: number } & Record<string, unknown>,
  "dataTableColumn"
>;
/** 合并后的读写参与方：同一函数既读又写时只有一张卡，但每个方向各自带自己的定位。 */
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
      <small>右侧固定为 DbTable；卡片可展开 1–2 跳 ERD</small>
    </div>
  );
}

function PartyCard({ data, selected }: NodeProps<PartyNode>) {
  const party = data.party;
  const site = data.site;
  const sides = data.sides.length > 0 ? data.sides : [party.side];
  // 读写都在同一处时只报一个位置；两侧位置不同则逐行给出，避免把读/写的行号混成一个。
  const where = data.sites.length > 1
    ? data.sites.map((item) => `${item.side === "reader" ? "读" : "写"} ${shortPath(item.file, 26)}:${item.line}`)
    : [`${shortPath(site.file, 26)}:${site.line}`];
  return (
    <div className={`data-party-card side-${party.side} ${selected ? "selected" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker">
        {sides.map((side) => (
          <span key={side} className={`data-party-role side-${side}`}>
            {side === "reader" ? "读 READ" : "写 WRITE"}
          </span>
        ))}
        <span>{kindIcon(party.kind)} {party.kind}</span>
      </div>
      <div className="symbol-title"><strong title={party.label}>{party.label}</strong></div>
      <div className="card-path" title={data.sites.map((item) => `${item.side} ${item.file}:${item.line}`).join(" / ")}>
        {where.join(" · ")}
      </div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

function TableCard({ data, selected }: NodeProps<TableNode>) {
  const table = data.table;
  const risks = dataTableRisks(table);
  const implicit = table.is_implicit;
  return (
    <div
      className={`data-table-card status-${table.ownership_status} ${table.is_shared_write ? "is-shared-write" : ""} ${implicit ? "is-implicit" : ""} ${selected ? "selected" : ""}`}
    >
      <Handle type="target" position={Position.Left} />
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
        <span>FK ↑{table.foreign_key_in_count} ↓{table.foreign_key_out_count}</span>
      </div>
      <div className="data-table-foot">
        <span className="data-table-src" title={`${table.file}:${table.line}`}>
          {shortPath(table.file, 22)}:{table.line}
        </span>
        <span className="data-table-actions">
          <button
            type="button"
            className="data-expand nodrag"
            title={`以 ${table.id} 为焦点展开 1 跳外键`}
            onClick={(event) => {
              event.stopPropagation();
              data.onExpandErd(table, 1);
            }}
          >展开1跳ERD</button>
          <button
            type="button"
            className="data-expand nodrag"
            title={`以 ${table.id} 为焦点展开 2 跳外键`}
            onClick={(event) => {
              event.stopPropagation();
              data.onExpandErd(table, 2);
            }}
          >展开2跳ERD</button>
        </span>
      </div>
      <Handle type="source" position={Position.Right} />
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

/** 诚实空态 / 筛选空态 / 焦点缺失：都不渲染空的 ReactFlow。 */
export function DataEmptyPanel({
  state,
  recipe,
  onRecipe,
  onView,
}: {
  state: DataEmptyState;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onView(view: ViewKind): void;
}) {
  return (
    <div className="data-empty">
      <div className="data-empty-head">
        <span className="eyebrow">{state.kind === "no_source" ? "暂无数据源" : "筛选后为空"}</span>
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
      <div className="data-empty-actions">
        {state.kind !== "no_source" && (
          <button
            type="button"
            className="summary-pill"
            onClick={() => onRecipe({ ...recipe, ...DATA_DEFAULTS })}
          >重置筛选</button>
        )}
        <Button variant="primary" onClick={() => onView("contracts")}>查看接口契约</Button>
        <button type="button" className="type-lens-toggle" onClick={() => onView("domain_governance")}>查看业务域边界</button>
      </div>
    </div>
  );
}

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  /** 选中表的一键 Blast Radius：设置真实 impact target。 */
  onImpact(targetId: string): void;
  /** 一键切到已交付的契约/领域视图（诚实空态里提供）。 */
  onView(view: ViewKind): void;
  /** 上报「这个仓库没有数据库资产」，供左栏收起无效筛选。 */
  onBusinessEmpty(empty: boolean): void;
}

export function DataModelView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onImpact,
  onView,
  onBusinessEmpty,
}: Props) {
  const spacePan = useSpacePan();
  const params = useMemo(() => dataModelParams(recipe), [recipe]);
  // 稳定序列化做请求身份：与数据模型无关的 recipe 字段变化不重发请求。
  const paramsKey = useMemo(() => JSON.stringify(params), [params]);
  const query = useData(() => client.dataModel(params), [client, paramsKey]);
  const data = query.data;
  const [selectedTableId, setSelectedTableId] = useState<string | null>(null);
  // 手动适配序号：只有「重置布局」会把它 +1，其余交互一律不碰视口。
  const [fitRequest, setFitRequest] = useState(0);

  // 查询口径变化时清空本地选择，避免用上一轮的表重建上下文动作。
  useEffect(() => {
    setSelectedTableId(null);
  }, [paramsKey]);

  // 数据重新投影后，旧选择已不在结果里时立即清理。
  useEffect(() => {
    if (selectedTableId === null) return;
    if (data && !data.tables.some((table) => table.id === selectedTableId)) {
      setSelectedTableId(null);
    }
  }, [data, selectedTableId]);

  const empty = useMemo(
    () => (data ? dataEmptyState(data, recipe) : null),
    [data, recipe],
  );
  // 「仓库里没有数据库资产」与「筛选后为空」是两回事：只有前者收起工具栏与左栏筛选，
  // 后者必须保留重置入口，否则用户被困在空结果里。
  const noSource = empty?.kind === "no_source";
  useEffect(() => {
    onBusinessEmpty(noSource);
  }, [noSource, onBusinessEmpty]);
  const assessment = useMemo(() => (data ? dataBudgetAssessment(data) : null), [data]);
  // 确认状态绑定到具体响应：换筛选、换 client 或重新拉数后，新 data 引用当帧就回到未确认。
  // 不用 effect 重置——它会漏掉同参数的新数据，还会在切换当帧按旧确认放行布局。
  const [forcedData, setForcedData] = useState<DataModelProjection | null>(null);
  const gate = budgetGate(assessment, forcedData !== null && forcedData === data);
  const budgetHolds = gate !== "render";
  const graph = useMemo(
    () => (data && !budgetHolds && data.tables.length > 0 ? dataModelLayoutGraph(data) : null),
    [data, budgetHolds],
  );
  const layout = useElkLayout(graph, DATA_MODEL_LAYOUT_OPTIONS);
  const links = useMemo(() => (data ? dataEdgeLinks(data) : []), [data]);

  const expandErd = useCallback((table: DataTableNode, hops: number) => {
    // 已经是「该表 + 该跳数」的 ERD：不重复写历史。
    if (recipe.dataMode === "erd" && recipe.dataFocusTable === table.id && recipe.dataErdHops === hops) {
      return;
    }
    onRecipe({
      ...recipe,
      dataMode: "erd",
      dataFocusTable: table.id,
      dataErdHops: hops,
    });
  }, [onRecipe, recipe]);

  const baseNodes = useMemo<GraphNode[]>(() => {
    if (!data || budgetHolds) return [];
    const erd = data.mode === "erd";
    const result: GraphNode[] = [];
    const tableSize = erd ? DATA_TABLE_SIZE_ERD : DATA_TABLE_SIZE;
    const columnPosition = layout.positions[DATA_TABLE_COLUMN_ID];
    if (!erd) {
      for (const container of data.containers) {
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
            tableCount: data.tables.length,
            foreignKeyCount: data.summary.foreign_key_count,
          },
        });
      }
    }
    for (const table of data.tables) {
      const position = layout.positions[table.id];
      // 布局竞态护栏：数据表列容器尚未就位时绝不创建表节点。
      if (!position || (!erd && !columnPosition)) continue;
      result.push({
        id: table.id,
        type: "dataTable",
        position: { x: position.x, y: position.y },
        width: position.width || tableSize.width,
        height: position.height || tableSize.height,
        ...(erd ? {} : { parentId: DATA_TABLE_COLUMN_ID, extent: "parent" as const }),
        zIndex: 1,
        data: { table, erd, onExpandErd: expandErd },
      });
    }
    if (!erd) {
      // 同一函数既读又写同一张表时，core 给出 reader/writer 两条记录；视图合并成一张卡，
      // 读边与写边仍各自指向它（边自己保留 relation 与颜色）。
      for (const merged of mergeDataParties(data.parties)) {
        const primary = merged.primary;
        const position = layout.positions[merged.key];
        const parentKey = dataContainerKey(primary.container_id);
        // 布局竞态护栏：父容器尚未就位时绝不创建子节点。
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
            site: dataPartySite(data, primary),
            sides: merged.sides,
            sites: merged.parties.map((item) => ({ side: item.side, ...dataPartySite(data, item) })),
          },
        });
      }
    }
    return result;
  }, [budgetHolds, data, expandErd, layout.positions]);

  const baseEdges = useMemo<DataFlowEdge[]>(() => {
    if (!data || budgetHolds) return [];
    // 只画两端都已落位的边：父容器/表还没就位时不能引用不存在的节点。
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
  }, [baseNodes, budgetHolds, data, layout.edges, links]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges);
  const selectedTable = data
    ? data.tables.find((table) => table.id === selectedTableId) ?? null
    : null;
  // 视口适配的布局身份：模式 + 焦点/跳数 + ELK 坐标签名（不看 hover/选中/overlay/拖拽）。
  const fitIdentity = useMemo(
    () => (data
      ? dataModelFitIdentity({
          mode: data.mode,
          focusTable: data.focus_table ?? null,
          hops: data.erd_hops,
          nodes: baseNodes,
        })
      : null),
    [baseNodes, data],
  );
  // 「重置布局」= 回到布局坐标 + 回到全图：reset 的既有语义保持不变，只把视口显式带上。
  const resetLayout = interaction.resetLayout;
  const resetLayoutAndFit = useCallback(() => {
    resetLayout();
    setFitRequest((previous) => previous + 1);
  }, [resetLayout]);

  const erd = data?.mode === "erd";
  const contextPath = data?.focus_table && !noSource ? (
    <ViewContextChip
      label="焦点表"
      value={data.focus_table}
      clearLabel="清除焦点表"
      onClear={() => onRecipe({ ...recipe, dataFocusTable: null })}
    />
  ) : undefined;
  const summaryPill = data && !noSource ? (
    <MetricsPopover
      title="数据模型摘要"
      summary={`${data.tables.length}/${data.total_count} 表 · ${data.edges.length} 关系`}
      metrics={[
        { label: "表总数（过滤后、截断前）", value: data.summary.total_tables, hint: data.mode === "erd" ? "局部 ERD 切片口径" : "读写所有权口径" },
        { label: "⚠ 多域共写", value: data.summary.shared_write_count, hint: "被 ≥2 个顶层分组写入的表", tone: data.summary.shared_write_count > 0 ? "warn" : "default" },
        { label: "隐式表", value: data.summary.implicit_count, hint: "代码有读写但无 DDL/ORM 定义" },
        { label: "单域表", value: data.summary.single_owner_count, hint: "只有一个写入分组" },
        { label: "只读表", value: data.summary.read_only_count, hint: "只有读取方" },
        { label: "外键关系", value: data.summary.foreign_key_count, hint: "foreign_key 子表 → 父表" },
        { label: "当前渲染表 / 关系", value: `${data.tables.length} / ${data.edges.length}`, hint: data.truncated ? `表上限 ${recipe.dataLimit}` : "未截断", tone: data.truncated ? "warn" : "default" },
        { label: "图活跃节点", value: dataActiveNodeCount(data), hint: "容器 + 读写方 + 表 + 列容器" },
        { label: "当前焦点表", value: data.focus_table ?? "自动", hint: erd ? `${data.erd_hops} 跳局部 ERD` : "所有权模式可点表展开 ERD" },
      ]}
    >
      {data.truncated && (
        <div className="metrics-note">
          显示 {data.tables.length}/{data.total_count} 表：表按风险/中心度稳定排序后截断。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const primaryAction = selectedTable ? (
    <button
      type="button"
      className="view-action"
      title={`以 ${selectedTable.id} 为震源运行真实影响面查询`}
      onClick={() => onImpact(selectedTable.id)}
    >影响面</button>
  ) : undefined;
  const hints = data && !empty ? data.hints : [];
  const banner = hints.length > 0 ? (
    <div className="view-banner warning" role="status">
      {hints.map((hint, index) => <span key={`${index}-${hint}`}>！{hint}</span>)}
    </div>
  ) : undefined;

  if (query.error) {
    return (
      <ViewShell className="data-model-view" ariaLabel="数据模型与表读写所有权">
        <div className="view-message error">数据模型查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || query.loading) {
    return (
      <ViewShell className="data-model-view" ariaLabel="数据模型与表读写所有权">
        <div className="view-message"><span className="spinner" />正在投影数据表读写所有权…</div>
      </ViewShell>
    );
  }

  return (
    <ViewShell
      className="data-model-view"
      ariaLabel="数据模型与表读写所有权"
      {...(contextPath ? { contextPath } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="data-model-canvas">
        {gate === "block" ? (
          <div className="view-message error">{assessment?.message}</div>
        ) : gate === "confirm" ? (
          <BudgetConfirm message={assessment?.message ?? ""} onForce={() => setForcedData(data)} />
        ) : empty ? (
          <DataEmptyPanel state={empty} recipe={recipe} onRecipe={onRecipe} onView={onView} />
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局{erd ? "局部聚合 ERD" : "所有权图"}…</div>
        ) : layout.error ? (
          <div className="view-message error">ELK 布局失败：{layout.error}</div>
        ) : (
          <ReactFlow
            className={spacePan ? SPACE_PAN_CLASS : undefined}
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            onNodesChange={interaction.onNodesChange}
            elevateNodesOnSelect={false}
            // 不用 `fitView` prop：它在节点量完尺寸前结算，会按半布局边界把 zoom 夹到 1。
            // 初始适配交给下面的 DataModelFitController（测量完成后按布局身份适配一次）。
            fitViewOptions={DATA_MODEL_FIT_OPTIONS}
            minZoom={0.04}
            maxZoom={1.8}
            nodesDraggable={!spacePan}
            nodesConnectable={false}
            onPaneClick={() => {
              interaction.clearSelection();
              setSelectedTableId(null);
            }}
            onNodeClick={(_, node) => {
              interaction.selectNode(node.id);
              const payload = node.data as {
                table?: DataTableNode;
                party?: DataPartyNode;
              };
              if (payload.table) {
                setSelectedTableId(payload.table.id);
                onNode(inspectorFromTable(payload.table));
                return;
              }
              if (payload.party) {
                setSelectedTableId(null);
                onNode(inspectorFromDataParty(data, payload.party));
              }
            }}
            onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
            onNodeMouseLeave={() => interaction.hoverNode(null)}
            onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
            onEdgeMouseLeave={() => interaction.hoverEdge(null)}
            onEdgeClick={(_, edge) => {
              interaction.selectEdge(edge.id);
              setSelectedTableId(null);
              const model = edge.data as (DataModelEdge & RoutedEdgeData) | undefined;
              // 外键边定位 edge.file:line；读写边定位读/写发生处。
              if (model) onEdge(dataEdgeTitle(model), [pathEdgeFromDataEdge(model)]);
            }}
          >
            <Background gap={24} size={1} color="var(--grid-dot)" />
            <LayoutFitController
              identity={fitIdentity}
              nodeCount={baseNodes.length}
              request={fitRequest}
            />
            <FlowCanvasControlIsland
              onReset={resetLayoutAndFit}
              canReset={interaction.canReset}
              fitPadding={0.08}
            />
          </ReactFlow>
        )}
        {!empty && data.tables.length > 0 && (
          <CanvasLegend title="数据模型图例" items={DATA_MODEL_LEGEND_ITEMS} />
        )}
      </div>
    </ViewShell>
  );
}
