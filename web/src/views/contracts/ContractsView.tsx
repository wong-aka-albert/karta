/**
 * 视图 8：接口契约与跨端通信图。
 *
 * 本文件包含:
 * - [`ContractsView`] —三段式 ELK 水平契约图（左调用方容器 / 中端点卡 / 右处理方容器），
 *   工具栏见 `ContractsToolbar.tsx`（含选中服务端 Handler 时的「展开执行流 →」）;
 * - [`EndpointCard`]/[`PartyCard`]/[`ContainerCard`] —端点、参与方与模块复合容器卡片;
 * - [`ContractFocusViewport`] —React Flow 内部的初始视口控制器：只在布局/筛选身份变化
 *   （或重置布局）时把视口落到 [`contractFocusTarget`] 选出的可读焦点上。
 *
 * 硬约束:
 * - ELK 只在 Worker 中运行；布局输入由 [`contractsLayoutGraph`] 纯函数给出，
 *   `useElkLayout` 在输入身份不匹配时返回空坐标，本视图再要求「父容器坐标存在」才挂子节点，
 *   因此竞态下不会把新参与方挂到上一轮旧容器里;
 * - 复合容器保留 `sections` 转绝对坐标的既有链路，`elevateNodesOnSelect={false}`;
 * - 初始视口不再对全部端点 `fitView`（32 端点时会被压到约 0.15、卡片不可读），
 *   改由 [`contractFocusTarget`] 选出的「端点 + 直接参与方」包围盒定位；
 *   全图适配仍由 React Flow `Controls` 的 fit 按钮负责，节点/边不因此增减。
 * - 不重新引入 `markerEnd`：线身与箭头统一交给 `ElkOrthogonalEdge` + `arrowGeometry`。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  Handle,
  Position,
  ReactFlow,
  useReactFlow,
  useStore,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { contractParams } from "../../state/params";
import type {
  ContractContainer,
  ContractEdge,
  ContractEndpointCard,
  ContractPartyNode,
  ContractsView as ContractsProjection,
  DataClient,
  PathEdge,
} from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { kindIcon, shortPath, type InspectorNode } from "../../shared/ui";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { CONTRACTS_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextChip,
  ViewShell,
} from "../../components/shell/ViewShell";
import { flowFromHandler } from "../../shared/viewShortcuts";
import { ContractToFlowAction } from "../../components/base/viewActions";
import { useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { useData } from "../../hooks/useData";
import {
  CONTRACTS_LAYOUT_OPTIONS,
  CONTRACT_BUS_ID,
  contractEdgeLinks,
  contractsLayoutGraph,
} from "../../layout/contractsGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import type { ViewRecipe } from "../../state/recipe";
import {
  contractFocusTarget,
  contractFocusViewport,
  type ContractFocusTarget,
} from "./contractsFocus";
import {
  contractActiveNodeCount,
  contractBudgetAssessment,
  contractContainerKey,
  contractEdgeTitle,
  contractEndpointTitle,
  contractHealthLabel,
  contractPartyKey,
  contractProtocolLabel,
  hasContractFilters,
  inspectorFromEndpoint,
  inspectorFromParty,
  pathEdgeFromContractEdge,
} from "../../shared/contractsShared";
import { BudgetConfirm } from "../../components/base/BudgetConfirm";
import { budgetGate } from "../../shared/budgetShared";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";

type ContainerNode = Node<
  { container: ContractContainer; side: ContractPartyNode["side"] } & Record<string, unknown>,
  "contractContainer"
>;
type PartyNode = Node<{ party: ContractPartyNode } & Record<string, unknown>, "contractParty">;
type BusNode = Node<
  {
    endpointCount: number;
    connected: number;
    dangling: number;
    orphan: number;
  } & Record<string, unknown>,
  "contractBus"
>;
type EndpointNode = Node<
  { endpoint: ContractEndpointCard } & Record<string, unknown>,
  "contractEndpoint"
>;
type GraphNode = Node<Record<string, unknown>>;
type ContractFlowEdge = Edge<RoutedEdgeData>;

function ContainerCard({ data }: NodeProps<ContainerNode>) {
  return (
    <div className={`business-container contract-container side-${data.side}`}>
      <strong>{data.container.label}</strong>
      <span>{data.container.endpoint_count} 端点 · {data.container.party_count} 参与方</span>
      <small title={data.container.path}>{shortPath(data.container.path, 36)}</small>
    </div>
  );
}

function BusCard({ data }: NodeProps<BusNode>) {
  return (
    <div className="business-container contract-bus-card">
      <strong>契约端点总线</strong>
      <span>
        {data.endpointCount} 端点 · ✓ {data.connected} · ⚠ {data.dangling} · ○ {data.orphan}
      </span>
      <small>HTTP / RPC / MCP · 中间列固定为契约端点</small>
    </div>
  );
}

function PartyCard({ data, selected }: NodeProps<PartyNode>) {
  const party = data.party;
  return (
    <div className={`contract-party-card side-${party.side} ${selected ? "selected" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker">
        <span className="contract-party-role">
          {party.side === "client" ? "调用方 CLIENT" : "处理方 HANDLER"}
        </span>
        <span>{kindIcon(party.kind)} {party.kind}</span>
      </div>
      <div className="symbol-title"><strong title={party.label}>{party.label}</strong></div>
      <div className="card-path" title={`${party.file}:${party.line}`}>
        {shortPath(party.file, 30)}:{party.line}
      </div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

function EndpointCard({ data, selected }: NodeProps<EndpointNode>) {
  const endpoint = data.endpoint;
  const health = contractHealthLabel(endpoint.health);
  return (
    <div className={`contract-endpoint-card health-${endpoint.health} ${selected ? "selected" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="contract-endpoint-head">
        <span className={`contract-protocol protocol-${endpoint.protocol}`}>
          {contractProtocolLabel(endpoint.protocol)}
        </span>
        {endpoint.method && <span className="contract-method">{endpoint.method}</span>}
        <span className={`contract-health ${health.className}`}>{health.icon} {health.text}</span>
      </div>
      <strong className="contract-endpoint-path" title={contractEndpointTitle(endpoint)}>
        {endpoint.path}
      </strong>
      <div className="contract-endpoint-meta tabular">
        <span>调用 {endpoint.caller_count}</span>
        <span>处理 {endpoint.handler_count}</span>
        <span title={`${endpoint.file}:${endpoint.line}`}>{shortPath(endpoint.file, 24)}:{endpoint.line}</span>
      </div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

const nodeTypes = {
  contractContainer: ContainerCard,
  contractBus: BusCard,
  contractParty: PartyCard,
  contractEndpoint: EndpointCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

function contractEdgeStyle(edge: ContractEdge) {
  const calls = edge.relation === "calls_endpoint";
  return {
    stroke: calls ? "var(--sem-fn)" : "var(--sem-trait)",
    strokeWidth: edge.confidence === "EXTRACTED" ? 1.7 : 1.3,
    ...(edge.confidence === "INFERRED" ? { strokeDasharray: "5 4" } : {}),
  };
}

/**
 * 初始视口控制器（渲染 `null`，只是 React Flow 内部的定位副作用）。
 *
 * - 只在身份键（布局/筛选 + 重置令牌）变化时应用一次 `setCenter`：悬停、选中、
 *   Audit/Blast 叠加、Inspector 开合与节点拖拽都不会把用户视口拉回初始位置;
 * - 画布尺寸来自 React Flow store，首帧拿不到尺寸/`panZoom` 时下一拍重试，不放弃定位;
 * - 全图适配仍归 `Controls` 的 fit 按钮，两者互不改写对方的视口。
 */
function ContractFocusViewport({
  target,
  resetToken,
}: {
  target: ContractFocusTarget | null;
  resetToken: number;
}) {
  const { setCenter } = useReactFlow();
  const width = useStore((state) => state.width);
  const height = useStore((state) => state.height);
  const appliedRef = useRef<string | null>(null);
  const key = target ? `${resetToken}:${target.key}` : null;
  const viewport = target && width > 0 && height > 0
    ? contractFocusViewport(target.rect, { width, height }, { anchor: target.endpointRect })
    : null;
  const centerX = viewport?.x;
  const centerY = viewport?.y;
  const zoom = viewport?.zoom;

  useEffect(() => {
    if (key === null || centerX === undefined || centerY === undefined || zoom === undefined) {
      return;
    }
    if (appliedRef.current === key) return;
    let cancelled = false;
    let timer: number | null = null;
    const apply = () => {
      void setCenter(centerX, centerY, { zoom, duration: 0 }).then((applied) => {
        if (cancelled) return;
        if (applied) {
          appliedRef.current = key;
          return;
        }
        // panZoom 尚未就位：下一拍重试；本次用户视口不会被动过。
        timer = window.setTimeout(apply, 64);
      });
    };
    apply();
    return () => {
      cancelled = true;
      if (timer !== null) window.clearTimeout(timer);
    };
  }, [key, centerX, centerY, zoom, setCenter]);

  return null;
}

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  /** 兼容旧调用方；端点卡上的 Blast 按钮已移除，影响面统一从右栏或 ⋯ 更多触发。 */
  onImpact?(targetId: string): void;
  /** 上报「这个仓库根本没有契约资产」，供左栏收起无效筛选。 */
  onBusinessEmpty(empty: boolean): void;
}

export function ContractsView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onBusinessEmpty,
}: Props) {
  const spacePan = useSpacePan();
  const params = useMemo(() => contractParams(recipe), [recipe]);
  // 用稳定序列化做请求身份：Audit/Blast 等无关 recipe 字段变化不重发契约查询，
  // 也不会在每次渲染时清掉刚选中的 Handler。
  const paramsKey = useMemo(() => JSON.stringify(params), [params]);
  const query = useData(() => client.contracts(params), [client, paramsKey]);
  const data = query.data;
  const [handlerId, setHandlerId] = useState<string | null>(null);

  // 数据重新投影后，旧 Handler/端点已不在结果里时立即清理上下文快捷动作。
  useEffect(() => {
    if (handlerId === null) return;
    const stillPresent = data?.parties.some(
      (party) => party.side === "server" && party.id === handlerId,
    );
    if (!stillPresent) setHandlerId(null);
  }, [data, handlerId]);

  // 查询口径变化时清空本地选择，避免用上一轮的参与方节点重建新的上下文动作。
  useEffect(() => {
    setHandlerId(null);
  }, [paramsKey]);

  // 未加任何筛选却一个端点都没有 = 这个仓库没有契约资产；左栏据此收起筛选控件。
  const noContracts = data !== null
    && data.endpoints.length === 0
    && data.total_count === 0
    && !hasContractFilters(recipe);
  useEffect(() => {
    onBusinessEmpty(noContracts);
  }, [noContracts, onBusinessEmpty]);

  const assessment = useMemo(() => (data ? contractBudgetAssessment(data) : null), [data]);
  // 确认状态绑定到具体响应：换筛选、换 client 或重新拉数后，新 data 引用当帧就回到未确认。
  // 不用 effect 重置——它会漏掉同参数的新数据，还会在切换当帧按旧确认放行布局。
  const [forcedData, setForcedData] = useState<ContractsProjection | null>(null);
  const gate = budgetGate(assessment, forcedData !== null && forcedData === data);
  const budgetHolds = gate !== "render";
  const graph = useMemo(
    () => (data && !budgetHolds && data.endpoints.length > 0 ? contractsLayoutGraph(data) : null),
    [data, budgetHolds],
  );
  const layout = useElkLayout(graph, CONTRACTS_LAYOUT_OPTIONS);
  const links = useMemo(() => (data ? contractEdgeLinks(data) : []), [data]);

  const baseNodes = useMemo<GraphNode[]>(() => {
    if (!data || budgetHolds) return [];
    const result: GraphNode[] = [];
    const appendContainers = (
      groups: ContractContainer[],
      side: ContractPartyNode["side"],
    ) => {
      for (const container of groups) {
        const key = contractContainerKey(side, container.id);
        const position = layout.positions[key];
        if (!position) continue;
        result.push({
          id: key,
          type: "contractContainer",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          zIndex: 0,
          data: { container, side },
        });
      }
    };
    appendContainers(data.client_groups, "client");
    const busPosition = layout.positions[CONTRACT_BUS_ID];
    if (busPosition) {
      result.push({
        id: CONTRACT_BUS_ID,
        type: "contractBus",
        position: { x: busPosition.x, y: busPosition.y },
        width: busPosition.width,
        height: busPosition.height,
        zIndex: 0,
        data: {
          endpointCount: data.endpoints.length,
          connected: data.summary.connected_count,
          dangling: data.summary.dangling_client_count,
          orphan: data.summary.orphan_server_count,
        },
      });
    }
    appendContainers(data.server_groups, "server");
    for (const endpoint of data.endpoints) {
      const position = layout.positions[endpoint.id];
      // 端点只挂在总线容器里；总线未就位时不渲染端点，避免新旧父容器混用。
      if (!position || !busPosition) continue;
      result.push({
        id: endpoint.id,
        type: "contractEndpoint",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        parentId: CONTRACT_BUS_ID,
        extent: "parent",
        zIndex: 1,
        data: { endpoint },
      });
    }
    for (const party of data.parties) {
      const key = contractPartyKey(party);
      const parentKey = contractContainerKey(party.side, party.container_id);
      const position = layout.positions[key];
      const parentPosition = layout.positions[parentKey];
      // 布局竞态护栏：父容器尚未就位时绝不创建子节点，避免混用上一轮旧容器。
      if (!position || !parentPosition) continue;
      result.push({
        id: key,
        type: "contractParty",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        parentId: parentKey,
        extent: "parent",
        zIndex: 2,
        data: { party },
      });
    }
    return result;
  }, [budgetHolds, data, layout.positions]);

  const baseEdges = useMemo<ContractFlowEdge[]>(() => {
    if (!data || budgetHolds) return [];
    return links.map((link) => {
      const route = layout.edges[link.id];
      return {
        id: link.id,
        type: "elk",
        source: link.source,
        target: link.target,
        data: { ...link.edge, ...(route ? { route } : {}) },
        style: contractEdgeStyle(link.edge),
      };
    });
  }, [budgetHolds, data, layout.edges, links]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges);
  // 初始焦点只在布局/筛选身份变化时重算：Audit/Blast 叠加、悬停、选中与拖拽都不改视口。
  const focusTarget = useMemo(
    () => (data ? contractFocusTarget(data, links, layout.positions) : null),
    [data, links, layout.positions],
  );
  const [focusToken, setFocusToken] = useState(0);

  const clearHandler = () => {
    setHandlerId(null);
  };

  // 「重置布局」同时恢复可读焦点：先还原被拖拽的坐标，再让控制器按身份键重新定位一次。
  // 全图 fit 由共享控制岛触发，与这个语义互不改写。
  const resetLayout = () => {
    interaction.resetLayout();
    setFocusToken((token) => token + 1);
  };

  // 当前选中的服务端 Handler：单一事实来源是 handlerId，避免持有过期节点。
  const handler = data?.parties.find(
    (party) => party.side === "server" && party.id === handlerId,
  ) ?? null;
  const contextPath = recipe.contractPathPrefix ? (
    <ViewContextChip
      label="前缀"
      value={recipe.contractPathPrefix}
      clearLabel="清除路径前缀"
      onClear={() => onRecipe({ ...recipe, contractPathPrefix: null })}
    />
  ) : undefined;
  const summaryPill = data ? (
    <MetricsPopover
      title="接口契约健康摘要"
      summary={`✓ ${data.summary.connected_count} · ⚠ ${data.summary.dangling_client_count} · ○ ${data.summary.orphan_server_count}`}
      metrics={[
        { label: "端点总数（过滤后、截断前）", value: data.summary.total_endpoints, hint: "按当前协议/健康态/作用域口径" },
        { label: "✓ 已连通", value: data.summary.connected_count, tone: "good", hint: "既有调用方也有处理方" },
        { label: "⚠ 悬空客户端", value: data.summary.dangling_client_count, tone: data.summary.dangling_client_count > 0 ? "warn" : "default", hint: "有调用方但无实现" },
        { label: "○ 孤立服务端", value: data.summary.orphan_server_count, tone: data.summary.orphan_server_count > 0 ? "warn" : "default", hint: "有处理方但无调用方" },
        { label: "当前渲染端点", value: data.endpoints.length, hint: data.truncated ? `已截断（上限 ${recipe.contractLimit}）` : "未截断", tone: data.truncated ? "warn" : "default" },
        { label: "图活跃节点", value: contractActiveNodeCount(data), hint: "容器 + 参与方 + 端点 + 总线" },
        { label: "契约边", value: data.edges.length, hint: "calls_endpoint / handled_by" },
      ]}
    >
      {data.truncated && (
        <div className="metrics-note">
          显示 {data.endpoints.length}/{data.total_count} 端点：端点按协议/路径稳定排序后截断。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const primaryAction = handler && flowFromHandler(recipe, handler) ? (
    <ContractToFlowAction recipe={recipe} handler={handler} onRecipe={onRecipe} />
  ) : undefined;
  const banner = data?.truncated ? (
    <div className="view-banner warning" role="status">
      <strong>端点已按预算截断</strong>
      <span>显示 {data.endpoints.length}/{data.total_count} 端点（上限 {recipe.contractLimit}）；按协议/路径稳定排序后截断。</span>
    </div>
  ) : undefined;

  if (query.error) {
    return (
      <ViewShell className="contracts-view" ariaLabel="接口契约与跨端通信" {...(contextPath ? { contextPath } : {})}>
        <div className="view-message error">契约图查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || query.loading) {
    return (
      <ViewShell className="contracts-view" ariaLabel="接口契约与跨端通信" {...(contextPath ? { contextPath } : {})}>
        <div className="view-message"><span className="spinner" />正在投影跨端契约…</div>
      </ViewShell>
    );
  }

  return (
    <ViewShell
      className="contracts-view"
      ariaLabel="接口契约与跨端通信"
      {...(contextPath ? { contextPath } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas">
        {gate === "block" ? (
          <div className="view-message error">{assessment?.message}</div>
        ) : gate === "confirm" ? (
          <BudgetConfirm message={assessment?.message ?? ""} onForce={() => setForcedData(data)} />
        ) : data.endpoints.length === 0 ? (
          <div className="view-message">
            {hasContractFilters(recipe)
              ? "当前协议/健康态/作用域过滤下没有端点；可重置筛选或放宽作用域。"
              : "当前索引未发现接口契约：请确认已用最新索引重新生成，且仓库包含 HTTP 路由、MCP 工具、.proto 或 OpenAPI 定义。"}
          </div>
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局三段契约图…</div>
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
            minZoom={0.04}
            maxZoom={1.8}
            nodesDraggable={!spacePan}
            nodesConnectable={false}
            onPaneClick={() => {
              interaction.clearSelection();
              clearHandler();
            }}
            onNodeClick={(_, node) => {
              interaction.selectNode(node.id);
              const payload = node.data as {
                party?: ContractPartyNode;
                endpoint?: ContractEndpointCard;
              };
              if (payload.party) {
                const party = payload.party;
                onNode(inspectorFromParty(party));
                if (party.side === "server") {
                  setHandlerId(party.id);
                } else {
                  clearHandler();
                }
                return;
              }
              if (payload.endpoint) {
                clearHandler();
                onNode(inspectorFromEndpoint(payload.endpoint));
              }
            }}
            onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
            onNodeMouseLeave={() => interaction.hoverNode(null)}
            onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
            onEdgeMouseLeave={() => interaction.hoverEdge(null)}
            onEdgeClick={(_, edge) => {
              interaction.selectEdge(edge.id);
              clearHandler();
              const contract = edge.data as ContractEdge | undefined;
              if (contract) {
                onEdge(contractEdgeTitle(contract), [pathEdgeFromContractEdge(contract)]);
              }
            }}
          >
            <Background gap={24} size={1} color="var(--grid-dot)" />
            <FlowCanvasControlIsland
              onReset={resetLayout}
              canReset={interaction.canReset}
              fitPadding={0.08}
            />
            <ContractFocusViewport target={focusTarget} resetToken={focusToken} />
          </ReactFlow>
        )}
        {data.endpoints.length > 0 && (
          <CanvasLegend title="契约图例" items={CONTRACTS_LEGEND_ITEMS} />
        )}
      </div>
    </ViewShell>
  );
}
